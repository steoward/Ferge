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

`Renderer::render` (`render.rs:1176`) has exactly two paths, and both end with
`glDepthMask(1)` + `GlProgram::unbind()`:

**Forward path** (`render.rs:1347-1423`):

| # | Step | Call | State it changes |
|---|------|------|------------------|
| 1 | clear | `glViewport`/`glClearColor`/`glClear` (`:1348`) | — |
| 2 | sky dome | `draw_sky` (`:1353`) | depth write off, cull off; restores both |
| 3 | PBR statics | street, bank, realbank, props (`:1372-1390`) | material uniforms per group |
| 4 | ground shadows | `draw_ground_shadows` (`:1393`) | blend on, depth write off |
| 5 | actors | `dyn_actors` + `draw_textured` (`:1406-1416`) | binds `pbr` again after the shadow program |
| 6 | overlays | `draw_overlays` (`:1419`) | per pass, restored at the end of each |
| 7 | tail | `glDepthMask(1)`, `unbind` (`:1421`) | — |

**Deferred path** (`render.rs:1226-1343`): clear + sky, then the G-buffer/lighting
pass through `ow_render::gpu_deferred`, then the forward overlays against that
frame's G-buffer projection (`render_for_overlays` returns the projection it used,
so a TAA reset or camera cut cannot desynchronise the overlays from the opaque
image), then `draw_ground_shadows`, then `draw_overlays`, then the tail.

**[read]** The sky is drawn with depth writes off and is only correct because it
is drawn *first* and every later pass depth-tests `LEQUAL` against the cleared
depth. Nothing pins that order.

**[read]** Each overlay pass restores the GL state it changed before it returns
(`draw_water` `:1580-1582`, `draw_emissive` `:1513-1515`, `draw_particles`
`:1487-1489`: depth-mask 1, blend off, cull on). Because the passes are
independent, a pass that is skipped (empty water, no emissive geometry, no
particles) cannot leave state behind for the next one. No pin covers this — a
new pass that forgets its tail would only show up as a visual regression.

**[closed, R19]** In the deferred path `draw_ground_shadows` used to leave the
shadow program bound, and `draw_overlays` may draw nothing at all (empty water, no
emissive, no particles), so the shadow program was still bound when
`GlProgram::unbind()` ran. The pass now binds `pbr` itself before it returns, so
the invariant "pbr is bound when the overlay block starts" is enforced by the pass
instead of by call ordering. The empty-buffer early-return is safe for the same
reason: both call sites bind `pbr` before the shadow pass, so returning early
leaves exactly the state the full pass would have left. `upload_scene_uniforms`
still runs *before* the shadow pass, which is why the shadow program's own uniform
uploads cannot disturb the scene uniforms.

## 2. `OVERLAY_ORDER`

`OVERLAY_ORDER = [Water, Emissive, Particles]` (`render.rs:837`) is iterated by
`draw_overlays` in `prologue/src/render.rs`.

**[pin]** `overlay_order_draws_emissive_after_water` (`render.rs:3638`) pins the
relative order: an additive emissive pass under the water plane would be dimmed by
the water's alpha blend, so emissive must come after water. `draw_emissive` uses
`SRC_ALPHA, ONE` (additive, `:1500`) while water and particles use
`SRC_ALPHA, ONE_MINUS_SRC_ALPHA`.

**[read]** All three are depth-tested but not depth-written, so their mutual order
is the only thing deciding who blends over whom; the array is the single source of
truth for that and should not be inlined anywhere.

## 3. Water pass and PBR-state neutralisation

`draw_water` in `prologue/src/render.rs` enables blend, disables depth writes and culling,
binds `pbr`, uploads the scene block, then sets `u_has_normal_map = 1`,
`u_normal_map = 1`, binds the water normal texture to unit 1, draws, and calls
`reset_material_state()` (`:1578`) before restoring GL state.

`reset_program_material` (`render.rs:878`) restores the eleven material flags and
scalars from `NEUTRAL_MATERIAL` (`:859`), rebinds units 1, 2, 7 and 8 to texture
0, and leaves unit 0 active. The samplers keep conventional units regardless of
their flags (albedo 0, normal 1, specular 2, detail 7, wrinkle 8) so an enabled
flag can never sample another map's texture.

**[pin]** `neutral_material_uses_conventional_sampler_units` (`render.rs:3624`)
pins the unit assignments and that every `has_*` flag is off.
**[pin]** `neutral_forward_material_disables_detail_and_wrinkle` (`:3882`) and
`forward_textured_material_carries_detail_inputs` (`:3856`) pin the forward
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
  attributes, so the whole crowd is **one draw call per caster kind present**
  (one, or two when both kinds are on screen); this GL path has no instanced
  attribute divisor, which is why the "one call" and the "per-instance transform"
  are the same mechanism here rather than two.
- An empty buffer skips the draw entirely (`draw_ground_shadows` early-returns),
  so a frame with nobody on the ground submits no shadow draw at all.
- Two shader modes are now submitted: `u_shadow_type = 1` for characters (dual
  foot ellipses + torso core AO) and `0` for vehicles (chassis box + four tire
  patches). The mode is carried per draw, not per vertex — see the vehicle
  paragraph below for why that is the only option on this path.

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

**Vehicles, closed (R19).** The shader's `u_shadow_type = 0` mode now has a
submitter: `App::collect_shadow_casters` pushes a second kind of caster for
`self.mission.car`, `police_cars` and every `pursuits[].car`, i.e. the same actor
lists the geometry builder already walks, so a vehicle shadow cannot outlive its
body — the caster vector is rebuilt from live cars every frame and nothing holds a
car index across frames.

Two decisions are recorded in the code rather than here:

- **Why two draw calls and not a per-vertex kind.** `ShadowKind` → `ShadowRange`
  (`render.rs`): the vertex format is `ow_render::mesh::Vertex`, which is the
  engine's shared contract with the deferred path, and the shader text itself
  lives in `crates/render/src/shader.rs`. Reading a kind out of the vertex stream
  would mean widening `Vertex` and editing the shared shader constant; the mode
  can only be per-draw state, so the pass draws one index range per kind present
  from a single vertex+index buffer. The ranges tile the index buffer exactly, and
  a pin asserts that tiling.
- **Why vehicles get their own grounding threshold.**
  `VEHICLE_GROUNDED_MAX_VERTICAL_SPEED = 1.5` m/s against the walker's `0.5`: a
  walker's vertical speed is a step bob or a kerb, so 0.5 is already generous; a
  car's suspension breathes and its body sways by more than that while all four
  tires are on the road, while a genuine ramp or bridge launch is several m/s.
  Copying the ped constant would have made every accelerating car drop its shadow.
  The blob is also placed at `Car::ground_y` — the road height `Car::build`
  anchors to — not at the chassis centre height, which is why a car on a crest
  keeps its blob on the road.

The train is deliberately excluded: a 40 m rail vehicle is modelled as one body
with per-bogie patches, and one quad stretched over its length would be a lie
about where the weight is. Destroyed and wrecked cars still cast — they are still
drawn and still on the ground.

**[pin]** `vehicle_shadow_casters_draw_in_vehicle_mode`,
`mixed_crowd_submits_one_range_per_kind`,
`airborne_vehicle_casts_nothing_and_grounds_on_its_own_threshold`, plus the three
character pins above. Together: N vehicles produce N quads in vehicle mode with
the vehicle footprint (asserted against the literal `1.35 × 2.65`, not the named
constant, so a footprint that shrinks to a walker's fails); a mixed crowd produces
exactly one range per kind with the right count each and ranges that tile the
buffer; the mode and index window that each draw call binds are asserted through
`shadow_draw_params`, not merely the range they came from; an airborne vehicle
produces none, and the two grounding thresholds are shown to disagree at 1.2 m/s.
Mutation-tested: grouping every caster under one kind, binding character mode for
every range, copying the ped threshold onto vehicles, and shrinking the vehicle
footprint each make a different pin fail.

**The upload names follow the selected shader source (R19, closed).** The pass now
has two possible source pairs — the `#version 130` Rust constants and the
HLSL-derived `#version 450` goldens — and the second one addresses every
ground-shadow uniform through a UBO block instance (`GroundShadowFrame.u_model`,
`GroundShadowParams.u_shadow_type`). Uploading the bare names against that source
returns location `-1` from `glGetUniformLocation`, `set_uniform_*` writes nothing,
and the pass draws with mode `0` (walker blobs under the chassis) and intensity
`0` (invisible) **without a single GL error** — the silent-wrong-image class.
`draw_ground_shadows` therefore takes all five names from
`shader::ground_shadow_uniforms_for(kind)` indexed by `self.shadow_source`, the
same value that selected the program text at construction (§ `Renderer::new`), and
the intensity is a named constant rather than an inline literal. Adding a uniform
or renaming a `cbuffer` now changes one table beside the shader text, not two
places that can drift apart.

**[pin]** `shadow_upload_names_match_the_declared_glsl_for_each_source` parses each
source pair with `shader::validate_glsl` and compares the *declared* name set
against the uploader's table in both directions, with a distinct message each way:
an uploaded name the GLSL does not declare (`-1`, silent no-op) and a declared name
the uploader never sets (left at its GL default). `shadow_uploads_follow_the_selected_source_kind`
covers both halves separately, because the shipped selector and the version gate
are now different questions: it drives the pure `ground_shadow_gate` for the
Rust↔derived table mapping, and asserts that the *shipped* selector answers
`RustConstant` for `"4.6.0"`, `"4.5.0"`, `"4.5"`, `"3.3.0 (Core Profile)"` and
`""` — the derived arm is implemented and deliberately not enabled
(`HLSL_GROUND_SHADOW_ARM_ENABLED = false`), so the shipped names stay bare on
every driver. That is also the pin that makes a stale `HlslDerived` capture
impossible, and it asserts behaviour rather than restating the constant.
`ground_shadow_uploads_record_the_names_and_values_the_draw_emits` replaces the
old constant-only intensity pin, which could not see the upload: `draw_ground_shadows`
now builds a pure plan of `(name, value)` entries (`[Mat4(proj), Mat4(view),
Float(intensity)]`, then `Mat4(model, IDENTITY)`) and applies it through one
`ShadowUpload::apply` site, so the values are inspectable headlessly. It uses
deliberately non-default matrices (`proj.m[0] = 7.5`, `view.m[5] = -3.25`) so a
swapped or dropped value cannot pass. Mutation-tested: making the lookup ignore
its kind fails the declaration pin; changing the intensity **argument** in the
plan to `0.70` fails with `left: Float("u_shadow_intensity", 0.7)` /
`right: Float("u_shadow_intensity", 0.78)`. Stated boundary: the pins prove the
name and value a frame *would* upload; the GL call itself is not observed, so a
direct `set_uniform_*` re-introduced inside `draw_ground_shadows` — bypassing the
plan — would be invisible to them. What the refactor buys is that there is no
literal left in the draw to edit.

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

`set_taa_enabled` and `taa_available` in `prologue/src/render.rs` gate TAA
on the deferred path only; `render` re-applies the flag to the GPU pipeline every
frame (`:1192-1196`) because the setter is idempotent and only drops history when
the value actually changes.

**[pin]** `taa_toggle_is_only_available_on_the_deferred_path` (`render.rs:3946`).

**[read]** `use_gpu_deferred` is only ever set true when a GPU pipeline exists
(`app.rs:307`, through `settle_gpu_deferred(...)`), and the `Some` comes from
`render.rs:969`. The invariant "`use_gpu_deferred` implies `gpu_deferred.is_some()`"
is enforced at the call site, not by the type: if it were ever violated, `render`
would clear and draw the sky for the deferred path and then fall through and
clear again for the forward path. Harmless (double clear, second sky draw) but
worth knowing before adding a second assignment site.

**[pin]** `gpu_deferred_never_outruns_the_pipeline` (`app.rs:2668`) pins the
decision itself as a truth table, so an edit that drops the capability operand
fails a test; a `debug_assert!` at the assignment site catches a violation in a
debug run. Not made structural: the field is a `pub bool` on the renderer
(`render.rs:746`), owned by another lane this wave, so making the flag
unrepresentable without the pipeline is a change to that type, not to this
decision. The residual is stated honestly rather than papered over: a *second*
assignment site added later would bypass both the pin and the assert, which is
why the assignment stays a single line calling one named function.

## 7. Resize is transactional

`Renderer::resize` in `prologue/src/render.rs` delegates to `commit_resize`,
which: skips `0x0` (minimised window) requests, rebuilds the
deferred targets *before* committing the new size when the pipeline is stale, and
propagates a rebuild failure instead of committing.

**[pin]** `resize_commits_the_new_size_only_after_the_deferred_rebuild`
(`render.rs:3532`) drives the minimised, unchanged, failed-rebuild, successful,
already-sized, deferred-disabled and stale-pipeline cases. Mutation-tested:
swallowing the rebuild error turns the expected `Err("out of memory")` into
`Ok(Some((1920, 1080)))` and the pin fails.

This closes F4 of `docs/reviews/qa-prologue-v2.md` ("`Renderer::resize` is
unreachable"): the app does reach it on a `client_size_changed` transition, and
the transactional property is pinned headlessly, without a GL window.

## 8. Snow and the billboard path

`build_snow` → `push_snow_quads` (both in `prologue/src/render.rs`) turns the snow
field's packed `[f32; 7]` flakes into quads using a camera basis, and
`fx::Fx::build` (`fx.rs:595`) does the same for particles and flashes through
`fx::quad_basis` (`fx.rs:214`).

**[pin]** `snow_quads_drop_hostile_flakes_and_keep_a_finite_basis`
(`render.rs:2937`), `fx_quads_survive_a_poisoned_camera_basis`
(`fx.rs:1399`), `screen_flash_drops_non_finite_gain_and_tint`
(`render.rs:3519`). All three were mutation-tested.

**[read]** The basis arrives straight from gameplay
(`camera_basis(&camera.view())` in `app.rs`) and would otherwise reach the vertex
buffer unguarded; the guard mirrors `ow_render::particles`' private
`billboard_basis` contract (same `1e-8` threshold, world-XY fallback) but
deliberately does not re-normalise a usable basis, so a sane camera's quad output
is bit-identical to before the guard.

**Closed (was `[gap — low]`) — the life-alpha denominator is sanitised before the
division.** `push_decal_quad` (`fx.rs:871`), `push_flash_quad` (`fx.rs:882`) and
`push_quad` (`fx.rs:897`) now call one helper, `fx::life_alpha(life, max_life)`
(`fx.rs:855`), which tests `max_life` *before* dividing. `(life / max_life).clamp(0.0, 1.0)`
propagated NaN in two ways, and the clamp could not have helped in either: a NaN
`max_life` gives `NaN` (`f32::clamp` does not sanitise NaN), and `inf / inf` is
also `NaN`. It was worse than "would propagate NaN if a future emitter stored a
bad lifetime": the *zero* lifetime case was already wrong-but-finite, returning
`1.0` — i.e. a dead effect drawn at full alpha forever instead of fading out.
Agreed behaviour, now pinned: a zero, negative or NaN `max_life` is a fully faded
quad (alpha `0.0`), and an infinite one is never expired (alpha `1.0`); before the
guard, `+inf` faded it to `0.0` and `0.0` drew it at `1.0` — both silently wrong.

**[pin]** one per geometry path: `decal_alpha_survives_a_hostile_lifetime`,
`flash_alpha_survives_a_hostile_lifetime`,
`particle_alpha_survives_a_hostile_lifetime` (`fx.rs`). Each covers `0.0`, `-1.0`,
`NaN` and `+inf`, asserts the four quad positions are finite and the alpha is in
`0..=1`, and asserts a *specific* value for the zero case rather than finiteness
alone (`left: 1.0 / right: 0.0` is the pre-guard failure — a finite wrong answer).

**The root fix is one layer down, in `crates/render/src/particles.rs:153`
`Particle::t()`**, which is the contract these prologue helpers mirror (the same
relationship `quad_basis` has with `particles::billboard_basis`, §8 above). It had
the identical hole — `if self.lifetime <= 0.0` is false for NaN, so
`(age / NaN).clamp(0.0, 1.0)` returned NaN straight into `size` and `color` —
and is now guarded by an explicit `is_nan` branch, pinned by
`the_life_alpha_stays_finite_for_a_hostile_lifetime`. Non-NaN behaviour there is
unchanged: a zero or negative lifetime still reads as fully expired (`1.0`, the
`age`-style forward fraction in that module), and an infinite one still reads as
fresh (`0.0`).

*Path correction:* this review's first version located the `push_*_quad` helpers
in `crates/render/src/particles.rs`. They are `prologue/src/fx.rs` functions over
`fx`'s own `Decal`/`Flash`/`Particle` types; `crates/render/**` is outside this
review's remit, as its own scope note says. The gap text is corrected here so the
review of record does not carry a wrong path.

## 9. Gameplay state that reaches GL

The guard class of this wave: values taken from gameplay that reach a uniform or
a vertex buffer without a finite check. Current state in the prologue:

| Value | Guard | Mark |
|-------|-------|------|
| Camera (`fov`, position, look) | `sanitized_camera_view` (`:1749`) applies `is_finite` per field and clamps FOV to 1..179; called first thing in `render` (`:1186`) | **[pin]** `hostile_camera_views_are_sanitised_before_uniforms` (`:3908`) |
| Environment (sun, fog, ambient) | `Env::params` (`:649`) returns a constant table; no gameplay floats | **[read]** |
| Detail scale/strength | `sanitized_detail` (`:1922`) | **[pin]** `non_finite_detail_inputs_are_sanitised_for_both_paths` (`:3790`) |
| Billboard basis | `fx::quad_basis` (`fx.rs:214`) | **[pin]** §8 |
| Snow focus / intensity | `Snow::update` keeps the last finite focus; `set_intensity` has explicit `is_finite` branches | **[pin]** `snow_keeps_recentring_after_a_poisoned_focus` (`fx.rs:1376`), `snow_intensity_rejects_non_finite_values` (`fx.rs:1348`) |
| Screen-flash gain/tint | `screen_flash_color` (`:1853`) | **[pin]** §8 |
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

1. **Overlay passes and their GL-state tails are read-verified only** (§1). A new
   pass that forgets to restore depth-mask/blend/cull would regress silently.
   A headless pin is possible for the pure part (an ordering/state table), not
   for the GL calls themselves.
2. ~~**Vehicles cast no contact shadow** (§4)~~ — **closed** (R19): vehicles are a
   second caster kind taken from the same actor lists, submitting the shader's
   `u_shadow_type = 0` mode as one index range per kind, with its own grounding
   threshold. Four new pins, mutation-proved.
3. ~~**`push_*_quad` life-alpha assumes a positive `max_life`** (§8)~~ —
   **closed**: one `fx::life_alpha` helper sanitises the denominator at all three
   call sites, pinned per geometry path, and the same hole in the mirrored
   `particles::Particle::t()` contract is closed with it. This entry mis-located
   the helpers in `crates/render/src/particles.rs`; they are `prologue/src/fx.rs`.
4. ~~**Deferred fall-through if `use_gpu_deferred` ever outruns the pipeline** (§6)~~ —
   **closed as a pinned invariant**, not made structural: the decision moved into
   `settle_gpu_deferred` and `gpu_deferred_never_outruns_the_pipeline` pins its
   truth table, with a `debug_assert!` at the assignment. The type-level fix would
   need the `pub bool` on the renderer to change, which is that lane's file.
5. ~~**The shadow program can stay bound when every overlay pass is empty** (§1)~~ —
   **closed** (R19): `draw_ground_shadows` ends by binding PBR itself, so the
   invariant "pbr is bound when the overlay block starts" is now enforced by the
   pass rather than by call ordering. The empty-buffer early-return keeps it too:
   both call sites bind PBR before the shadow pass, so the early return leaves the
   state exactly as the pass would have left it. This is a GL-state claim, so it
   is `[read]`-verified, not pinned — the state change is not observable headlessly.
   What would make it observable: a GL state tracker (wrapping `glEnable`/
   `glUseProgram`/`glDepthMask` in a recording shim and asserting the bound program
   at the first overlay draw), which is today a test of the shim rather than of the
   renderer, or a GPU capture with `apitrace`/RenderDoc asserting the same thing on
   a real frame. Either would cost a capture artefact in CI; neither is a headless
   `#[test]`.

Closed since the first version of this review: per-actor ground shadows (§4, now
pinned), vehicle shadows as a second caster kind (§4, pinned), the shadow program
leaking into the overlay block (§1 gap 5), the unconditional forward-path cascade
refit (§5), and the mojibake doc comment on the old `ground_shadow_matrix` (the
function is now the documented free function `render::ground_shadow_matrix`, and
the `3×3` text is gone with it).

## What is *not* in scope of this review

`crates/render/**` (shared GPU pipeline, covered by its own lane), the deferred
lighting maths (`ow_render::gpu_deferred`), and the GL context itself. This
review covers the prologue's own submission order and state management.
