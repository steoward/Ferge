# Prologue render pipeline — review of record

**Scope:** `prologue/src/render.rs` (the prologue's own forward + deferred frame
submission), and the prologue-side paths that feed it — `prologue/src/fx.rs`
(particles/snow), `prologue/src/hud.rs` and `prologue/src/ui.rs` (the 2D overlay
drawn on top), `prologue/src/app.rs` (frame driver, resize wiring).

**Baseline:** first written against HEAD `547f6d4`, then updated in place by R18
(per-actor ground shadows, conditional cascade refit, the mojibake comment). Line
numbers are from the tree at the time of writing and will drift; each item names
the symbol as well.

**Why this file exists.** The wave-5 prologue review
(`docs/reviews/qa-wave5-prologue.md`) is a HUD/camera/audio/ROADMAP review: of its
fourteen findings, none names `prologue/src/render.rs` or `prologue/src/fx.rs`.
That left the prologue's frame ordering, blend/depth state and pass
neutralisation reviewed only by whoever last touched them. This is the missing
review.

**Method.** Every item was checked by reading the code at the baseline. Where a
headless test already pins the property, the test is cited and the item is marked
`verified with pin`; those pins are believed because each was mutation-tested when
it was written (a mutation that reintroduces the bug makes the pin fail). Items
with no pin are marked `verified by reading` — true today, unprotected against
regression. Items where the code does not do what its own doc comment claims are
marked `gap`, and are the point of writing this down.

Legend: **[pin]** verified with pin · **[read]** verified by reading ·
**[gap]** gap (doc overclaims, behaviour missing, or unprotected invariant).

---

## 1. Frame ordering

`Renderer::render` (`render.rs:1084`) has exactly two paths, and both end with
`glDepthMask(1)` + `GlProgram::unbind()`:

**Forward path** (`render.rs:1249-1325`):

| # | Step | Call | State it changes |
|---|------|------|------------------|
| 1 | clear | `glViewport`/`glClearColor`/`glClear` (`:1250`) | — |
| 2 | sky dome | `draw_sky` (`:1505`) | depth write off, cull off; restores both |
| 3 | PBR statics | street, bank, realbank, props (`:1271-1292`) | material uniforms per group |
| 4 | ground shadows | `draw_ground_shadows` (`:1488`) | blend on, depth write off |
| 5 | actors | `dyn_actors` + `draw_textured` (`:1297-1318`) | binds `pbr` again after the shadow program |
| 6 | overlays | `draw_overlays` (`:1424`) | per pass, restored at the end of each |
| 7 | tail | `glDepthMask(1)`, `unbind` (`:1323`) | — |

**Deferred path** (`render.rs:1128-1247`): clear + sky, then the G-buffer/lighting
pass through `ow_render::gpu_deferred`, then the forward overlays against that
frame's G-buffer projection (`render_for_overlays` returns the projection it used,
so a TAA reset or camera cut cannot desynchronise the overlays from the opaque
image), then `draw_ground_shadows`, then `draw_overlays`, then the tail.

**[read]** The sky is drawn with depth writes off and is only correct because it
is drawn *first* and every later pass depth-tests `LEQUAL` against the cleared
depth. Nothing pins that order.

**[read]** Each overlay pass restores the GL state it changed before it returns
(`draw_water` `:1482-1484`, `draw_emissive` `:1415-1417`, `draw_particles`
`:1389-1391`: depth-mask 1, blend off, cull on). Because the passes are
independent, a pass that is skipped (empty water, no emissive geometry, no
particles) cannot leave state behind for the next one. No pin covers this — a
new pass that forgets its tail would only show up as a visual regression.

**[gap — low]** In the deferred path `draw_ground_shadows` binds the shadow
program and `draw_overlays` may draw nothing at all (empty water, no emissive, no
particles), leaving the shadow program bound when `GlProgram::unbind()` runs.
Since R18 the shadow pass may also skip binding entirely (no grounded actors).
It is harmless either way because nothing draws between those calls, but the
invariant "pbr is bound when the overlay block starts" is still not enforced;
`upload_scene_uniforms` is called *before* the shadow pass that rebinds the
program, which is why it works at all.

## 2. `OVERLAY_ORDER`

`OVERLAY_ORDER = [Water, Emissive, Particles]` (`render.rs:748`) is iterated by
`draw_overlays` (`:1424`).

**[pin]** `overlay_order_draws_emissive_after_water` (`render.rs:2711`) pins the
relative order: an additive emissive pass under the water plane would be dimmed by
the water's alpha blend, so emissive must come after water. `draw_emissive` uses
`SRC_ALPHA, ONE` (additive, `:1402`) while water and particles use
`SRC_ALPHA, ONE_MINUS_SRC_ALPHA`.

**[read]** All three are depth-tested but not depth-written, so their mutual order
is the only thing deciding who blends over whom; the array is the single source of
truth for that and should not be inlined anywhere.

## 3. Water pass and PBR-state neutralisation

`draw_water` (`render.rs:1439`) enables blend, disables depth writes and culling,
binds `pbr`, uploads the scene block, then sets `u_has_normal_map = 1`,
`u_normal_map = 1`, binds the water normal texture to unit 1, draws, and calls
`reset_material_state()` (`:1480`) before restoring GL state.

`reset_program_material` (`render.rs:789`) restores the eleven material flags and
scalars from `NEUTRAL_MATERIAL` (`:770`), rebinds units 1, 2, 7 and 8 to texture
0, and leaves unit 0 active. The samplers keep conventional units regardless of
their flags (albedo 0, normal 1, specular 2, detail 7, wrinkle 8) so an enabled
flag can never sample another map's texture.

**[pin]** `neutral_material_uses_conventional_sampler_units` (`render.rs:2697`)
pins the unit assignments and that every `has_*` flag is off.
**[pin]** `neutral_forward_material_disables_detail_and_wrinkle` (`:2955`) and
`forward_textured_material_carries_detail_inputs` (`:2929`) pin the forward
program's detail/wrinkle contract.
**[read]** `draw_water` calls the same reset as `draw_textured`'s tail, so the
"state after water" and "state after a textured batch" can never diverge — that
equality is the actual reason the reset is a free function.

**[gap — low]** No pin asserts that unit 0 is the active unit when `draw_water`
returns. `bind_texture_unit(1, ...)` is only observable through a live GL context,
so this one stays read-verified.

## 4. Ground shadows

**Was [gap — medium]**: `draw_ground_shadows` was documented as "soft
ground-contact blobs **under the actors**" but drew one static quad at
`u_model = IDENTITY` built once by `build_ground_shadow(1.35, 2.65)` — a single
patch on the world origin — while `Renderer::ground_shadow_matrix`, the helper
that would place a blob under a moving actor, had no callers anywhere in the
workspace. Documented feature, no implementation, and no failing test to point
at. **Closed** (commit "R18"): the pass is now per-actor.

How it works now:

- `App::collect_shadow_casters` (`app.rs`) walks the same five actor lists the
  geometry builder walks (player, Trevor, Brad, hostages, cops) and pushes one
  `ShadowCaster` per actor into a reused `Vec`: foot position, facing, the
  character footprint, and `actor_is_grounded(feet, vel)`. The frame driver owns
  the actor list, so it owns "who is an actor"; the renderer never reaches back
  into the simulation.
- `Renderer::build_ground_shadows` (`render.rs`) → `push_ground_shadow_quads`
  bakes one quad per **grounded, finite** caster through `ground_shadow_matrix`,
  which now translates to `pos.y + GROUND_SHADOW_LIFT` so a blob on the bank
  sits on the bank rather than on the road plane. Airborne casters, non-finite
  positions/yaws and degenerate footprints are dropped instead of being baked in
  as NaN or a flipped-winding quad.
- The transforms are baked into the vertex buffer, not pushed as instanced
  attributes, so the whole crowd is **one draw call**; this GL path has no
  instanced attribute divisor, which is why the "one call" and the "per-instance
  transform" are the same mechanism here rather than two.
- An empty buffer skips the draw entirely (`draw_ground_shadows` early-returns),
  so a frame with nobody on the ground submits no shadow draw at all.
- `u_shadow_type` is now `1` (character: dual foot ellipses + torso core AO).
  `0` is the shader's vehicle mode, which nothing submits — see the gap below.

**[pin]** `ground_shadow_submission_is_one_blob_per_grounded_actor`,
`ground_shadow_blob_follows_its_actor_yaw`, and
`actor_grounding_policy_separates_walking_from_falling` (`render.rs`). Together
they pin exactly the claim the doc makes: N grounded actors produce N blobs, each
centred on its own actor's XZ and at that actor's own surface height (compared as
vertex positions, not pixels); an airborne actor produces none; no grounded actor
produces an empty buffer; the footprint's scale and yaw reach the vertices; and
the grounding policy separates a walking bob from a fall. Mutation-tested: always
drawing airborne casters, dropping the actor's own height back to the old fixed
plane, dropping the yaw, and hard-coding `actor_is_grounded` to true each make a
different pin fail.

**[read]** The pass is placed before the actors in the forward path and after the
deferred opaque pass: both are correct for a blended decal that must not
depth-write, since it is depth-tested against already-written geometry.

**[gap — low, new]** Vehicles cast nothing. The shadow shader's `u_shadow_type = 0`
mode (chassis box + four tire patches) is currently unused, and cars, pursuits
and the train have no contact shadow at all. Wiring them up is a second caster
kind (footprint scale plus the other shader mode, i.e. a second draw call or a
type in the vertex stream) and was deliberately left out of the smallest honest
fix.

## 5. Shadow cascades

`update_shadow_cascades` (`render.rs`) refits all four cascades
(`SHADOW_CASCADE_COUNT = 4`, `SHADOW_MAP_SIZE = 1024`) from the frame's camera
when the deferred path will consume them, and that path reads them via
`GpuLighting::with_cascades`.

**[pin]** `shadow_cascades_convert_to_gpu_layers`.
**[read]** The refit is now conditional on `use_gpu_deferred` — the forward path
renders with the legacy single shadow map and no longer fits four cascades per
frame that nothing reads (was a [gap — low] in the first version of this review;
closed in R18). An empty or single cascade vector still falls back to the legacy
single shadow map inside the GPU pipeline, which is what keeps the forward path's
absence of cascades from being a special case.

## 6. Deferred / TAA handoff

`set_taa_enabled` (`render.rs:994`) and `taa_available` (`render.rs:730`) gate TAA
on the deferred path only; `render` re-applies the flag to the GPU pipeline every
frame (`:1100-1104`) because the setter is idempotent and only drops history when
the value actually changes.

**[pin]** `taa_toggle_is_only_available_on_the_deferred_path` (`render.rs:3019`).

**[read]** `use_gpu_deferred` is only ever set true when a GPU pipeline exists
(`app.rs:291`: `opts.gpu_deferred && renderer.gpu_deferred.is_some()`), and the
`Some` comes from `render.rs:969`. The invariant "`use_gpu_deferred` implies
`gpu_deferred.is_some()`" is enforced at the call site, not by the type: if it
were ever violated, `render` would clear and draw the sky for the deferred path
and then fall through and clear again for the forward path. Harmless (double
clear) but worth knowing before adding a second assignment site.

## 7. Resize is transactional

`Renderer::resize` (`render.rs:947`) delegates to `commit_resize`
(`render.rs:698`), which: skips `0x0` (minimised window) requests, rebuilds the
deferred targets *before* committing the new size when the pipeline is stale, and
propagates a rebuild failure instead of committing.

**[pin]** `resize_commits_the_new_size_only_after_the_deferred_rebuild`
(`render.rs:2605`) drives the minimised, unchanged, failed-rebuild, successful,
already-sized, deferred-disabled and stale-pipeline cases. Mutation-tested:
swallowing the rebuild error turns the expected `Err("out of memory")` into
`Ok(Some((1920, 1080)))` and the pin fails.

This closes F4 of `docs/reviews/qa-prologue-v2.md` ("`Renderer::resize` is
unreachable"): the app does reach it on a `client_size_changed` transition, and
the transactional property is pinned headlessly, without a GL window.

## 8. Snow and the billboard path

`build_snow` (`render.rs:1530`) → `push_snow_quads` (`:1679`) turns the snow
field's packed `[f32; 7]` flakes into quads using a camera basis, and
`fx::Fx::build` (`fx.rs:595`) does the same for particles and flashes through
`fx::quad_basis` (`fx.rs:214`).

**[pin]** `snow_quads_drop_hostile_flakes_and_keep_a_finite_basis`
(`render.rs:2537`), `fx_quads_survive_a_poisoned_camera_basis`
(`fx.rs:1361`), `screen_flash_drops_non_finite_gain_and_tint`
(`render.rs:2592`). All three were mutation-tested.

**[read]** The basis arrives straight from gameplay
(`camera_basis(&camera.view())` in `app.rs`) and would otherwise reach the vertex
buffer unguarded; the guard mirrors `ow_render::particles`' private
`billboard_basis` contract (same `1e-8` threshold, world-XY fallback) but
deliberately does not re-normalise a usable basis, so a sane camera's quad output
is bit-identical to before the guard.

**[gap — low]** `push_quad`/`push_decal_quad`/`push_flash_quad` compute life
alpha as `(life / max_life).clamp(0.0, 1.0)`. That is only safe because
`max_life` is always a positive literal and the particle pool already rejects
non-finite state via `particle_is_finite`; the clamp itself would propagate NaN.
Read-verified, not pinned.

## 9. Gameplay state that reaches GL

The guard class of this wave: values taken from gameplay that reach a uniform or
a vertex buffer without a finite check. Current state in the prologue:

| Value | Guard | Mark |
|-------|-------|------|
| Camera (`fov`, position, look) | `sanitized_camera_view` (`:1608`) applies `is_finite` per field and clamps FOV to 1..179; called first thing in `render` (`:1094`) | **[pin]** `hostile_camera_views_are_sanitised_before_uniforms` (`:2981`) |
| Environment (sun, fog, ambient) | `Env::params` (`:585`) returns a constant table; no gameplay floats | **[read]** |
| Detail scale/strength | `sanitized_detail` (`:1781`) | **[pin]** `non_finite_detail_inputs_are_sanitised_for_both_paths` (`:2863`) |
| Billboard basis | `fx::quad_basis` (`fx.rs:214`) | **[pin]** §8 |
| Snow focus / intensity | `Snow::update` keeps the last finite focus; `set_intensity` has explicit `is_finite` branches | **[pin]** `snow_keeps_recentring_after_a_poisoned_focus` (`fx.rs:1338`), `snow_intensity_rejects_non_finite_values` (`fx.rs:1310`) |
| Screen-flash gain/tint | `screen_flash_color` (`:1712`) | **[pin]** §8 |
| Water tint | derived from `p.fog_color`, i.e. the constant table | **[read]** |

The rule that bit `crates/render/src/material.rs` earlier this wave —
`f32::clamp` does not sanitise NaN — applies to every row above: each guard has
an explicit `is_finite` branch, not a bare `clamp`.

## 10. Findings against `prologue/src/hud.rs` and `prologue/src/ui.rs`

These were opened by `qa-wave5-prologue.md` and are closed (or re-classified)
here.

**M-01 — "a steady HUD allocates nothing per frame"** — the doc claim was false
in two places and its specific citations were also stale:

- `ui.rs`'s layout path *is* allocation-free at HEAD: `CommandWriter::push_text`
  (`ui.rs:952`) reuses the command's `String` via `reuse_text`, and
  `Widget::Paragraph` (`ui.rs:1088`) writes wrapped lines through
  `begin_text`/`append_text` instead of building `Vec<String>` lines
  (`wrap_text`, `ui.rs:90`, has no non-test caller left). The review's
  `text.clone()` / per-paragraph `wrap_text` citations no longer exist —
  **fixed since the review**.
- `hud.rs` itself still allocated on the steady path: `draw_weapon`,
  `draw_money` and `draw_police` each built a `String` per frame with
  `format!`, and every pause-menu row built one per frame. **Fixed here**: the
  readouts now write into `READOUT_TEXT`, a per-thread scratch buffer, through
  `write_ammo_pair`, `write_haul`/`write_money`, `write_hostiles` and
  `write_menu_value`. `format_money` keeps its digits-only contract (the `ui.rs`
  templates write their own `$`).
  **[pin]** `readout_writers_reuse_their_buffers` (`hud.rs`),
  `menu_values_format_into_a_reused_buffer` (`hud.rs`).
- The module doc (`hud.rs:1-19`) now states the property it actually has and
  names both invariants that keep it true.

**L-02 — `hit_marker_segments` accepted infinite extents** — `gap.max(0.0)`
sanitises NaN but passes `+∞` through, and an infinite gap or length sends every
tick endpoint to `±∞` (and `∞ - ∞` to NaN), so one hostile extent replaced the
whole hit marker with unrenderable geometry. **Fixed**: extents go through
`sanitize_extent`, a non-finite centre collapses to the origin.
**[pin]** `hit_marker_segments_reject_non_finite_extents` (`hud.rs`), mutation
→ `tick endpoint = -inf`.

**L-03 — `reuse_optional_string` freed the buffer it existed to reuse** — the
`None` arm assigned `*slot = None`, dropping the `String`, so a line that toggles
off and on (the objective sub-line does, once per mission stage) allocated again
on every toggle. **Fixed**: the cleared buffer is parked in `SPARE_OPTIONAL_TEXT`
and taken back on the next set; the slot still reads `None` while cleared, so
callers keep skipping an absent line (an empty `Some("")` would draw a blank
line — a visible change, not a fix).
**[pin]** `optional_line_reuses_its_buffer_across_a_toggle` (`hud.rs`), mutation
→ `the cleared buffer must be parked, not freed`.

**Residual rows from `qa-wave5-prologue.md` that live in this scope** — none:
M-02, D-01, L-01, L-04…L-09, I-01 and I-02 name `crates/world/src/camera.rs`,
`crates/world/src/environment.rs`, `prologue/src/audio.rs`, `docs/ROADMAP.md` or
other `hud.rs` regions. The camera residuals (L-04/L-05/L-06) were fixed in the
same lane as this review.

---

## Gaps, in priority order

1. **Vehicles cast no contact shadow** (§4, new). The character path is closed,
   but cars, pursuits and the train are still unshadowed and the shader's
   `u_shadow_type = 0` vehicle mode has no submitter. Needs a second caster kind
   (footprint + shader mode), which is why it was not folded into the smallest
   honest fix.
2. **Overlay passes and their GL-state tails are read-verified only** (§1). A new
   pass that forgets to restore depth-mask/blend/cull would regress silently.
   A headless pin is possible for the pure part (an ordering/state table), not
   for the GL calls themselves.
3. **`push_*_quad` life-alpha assumes a positive `max_life`** (§8). True today;
   the clamp would propagate NaN if a future emitter ever stores a bad lifetime.
4. **Deferred fall-through if `use_gpu_deferred` ever outruns the pipeline** (§6).
   Double clear, harmless, unenforced by the type.
5. **The shadow program can stay bound when every overlay pass is empty** (§1):
   `draw_ground_shadows` may now skip binding entirely, and when it does bind and
   the overlays draw nothing, `GlProgram::unbind()` is what ends the frame. No
   draw happens in between, so it is harmless; it is written down because the
   invariant "pbr is bound when the overlay block starts" is still only true by
   ordering.

Closed since the first version of this review: per-actor ground shadows (§4, now
pinned), the unconditional forward-path cascade refit (§5), and the mojibake doc
comment on the old `ground_shadow_matrix` (the function is now the documented
free function `render::ground_shadow_matrix`, and the `3×3` text is gone with it).

## What is *not* in scope of this review

`crates/render/**` (shared GPU pipeline, covered by its own lane), the deferred
lighting maths (`ow_render::gpu_deferred`), and the GL context itself. This
review covers the prologue's own submission order and state management.
