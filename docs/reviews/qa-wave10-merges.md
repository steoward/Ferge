# QA review — wave-10 merges (`3da867a..f18934d`)

Scope: every source commit in `git log --oneline 3da867a..HEAD` at HEAD
`f18934d`, reviewed with `git show <hash>` and full-file context at HEAD:

- `c1edd1b` fix(render): top-left rule for the software shadow-depth rasterizer
- `182e6a9` fix(benchmark): surface-identity exclusion from parity
- `b799475` docs(prologue): forward-fallback detail documentation + pin test
- `f18934d` fix(prologue-inventory): trigger re-base, holstered cap, reload-cancel

Skipped as docs-only (verified by `--stat`): `5f8a629`, `670aaff`, `90d67a8`.
Line numbers are at HEAD `f18934d`. No source, test or config files were
modified; the only file written is this report.

## Counts

| Severity | Count |
|---|---|
| High | 0 |
| Medium | 5 |
| Low | 1 |

Findings: S1 (shadow epsilon holes), B1 (benchmark gate masking),
B2 (benchmark per-pixel readback cost), I1 (trigger re-base asymmetry),
I2 (zero-ammo pickup consumption, pre-existing/retained), D1 (forward pin
test tautology). Severity here means shipped-behaviour or gate-integrity
impact within the reviewed commit, not style.

Headline verdicts on the four commissioned deep-dives:

- **Trigger re-base:** a held trigger can still double-fire — on an Auto
  weapon it fires with no fresh press (I1). It cannot double-fire a Semi,
  but a Semi's first press after a switch is eaten if it arrives before the
  first released poll (I1).
- **Holstered fire-debt cap:** does not change legitimate equipped rapid
  fire; only non-current slots are capped, and one banked shot is preserved
  (see Verified OK).
- **ReloadCancelled contract:** every in-repo consumer handles it; the sole
  exhaustive match was updated, and the reload HUD polls state rather than
  events (see Verified OK).
- **Benchmark exclusion:** yes, it can hide a genuine divergence — a
  localized normal-only divergence evades the interior/edge/max gates,
  although the overall MAE/p95 gates still include excluded pixels (B1).

## Tests run (targeted only)

- `cargo test -p ow-render shared_shadow_edge_is_written_by_exactly_one_triangle`
  — 1 passed.
- `cargo test -p ow-render --lib -- shared top_left shadow` — 37 passed,
  2 ignored.
- `cargo test -p ferge-prologue --lib -- switching held cancelling holstered
  give_weapon_never pickup_event_rides forward_fallback` — 13 passed,
  1 failed. All seven new `f18934d` weapons tests passed. The one failure
  (`forward_fallback_shader_has_no_detail_or_wrinkle_inputs`) is **external**:
  uncommitted edits to `crates/render/src/shader.rs` and
  `prologue/src/render.rs` appeared in the working tree during this review
  (the tree was clean at session start; neither file is in the reviewed
  range). Those edits add `u_detail_map` etc. to `PBR_FRAGMENT_SHADER`, which
  trips the pin by design. At HEAD the pinned strings are absent from
  `PBR_FRAGMENT_SHADER` (verified via `git show HEAD:...`), so the test
  passes at HEAD. The benchmark binary itself was not run (GPU parity
  harness; also would compile against the dirty tree).

---

## Findings

### S1 — Medium — `c1edd1b`: shadow-depth rasterizer inherits the f32 epsilon both-reject hole

- Where: `crates/render/src/deferred.rs:2344-2351` (`edge_covers`,
  owner `w >= -1e-5` / non-owner `w > 1e-5`) applied at `:2543-2548` in
  `raster_depth_triangle` (top-left flags `:2531-2533`), with `edge()` at
  `:2332-2334`. Callers: directional `:1128`, spot `:1208`,
  cascades/point `:1315`.
- Evidence: in exact arithmetic the band partitions a shared edge, but the
  two triangles evaluate the edge from reversed endpoints, so the f32
  values are not exact negations, and at shadow-map coordinates (up to
  1024) each product is ~10^6 with ulp ~0.06 — dwarfing the absolute
  `1e-5` tolerance. Deterministic counterexample (IEEE-f32 evaluation of
  `edge()`, reproduced out-of-tree): shared edge
  A=(582.544, 443.643) → B=(856.656, 782.699), pixel centre
  P=(780.5, 688.5), essentially on AB (true f64 edge value 7.2e-4, i.e.
  ~1.7e-6 texels off the segment). A→B direction (dy>0, non-owner):
  `w = 0.0`, not `> 1e-5` → rejected. B→A direction (dy<0, owner):
  `w = -0.001953125 < -1e-5` → rejected. Both triangles reject a texel
  centre that lies on their shared edge: the shadow texel keeps its
  cleared far depth (1.0), i.e. a one-texel light-leak pinhole along
  caster edges. The pre-commit rule (`w < 0.0` reject) accepted `w == 0`
  from both sides, so this hole class is new exposure in the shadow pass,
  extending the already-known colour-pass residual (ROADMAP Next item 23,
  wave6 F2). The new test (`:5193-5252`) only uses 8×8 coordinates where
  the arithmetic is exact, so it cannot see this.
- Minimal fix: evaluate `edge()` in f64 in `raster_depth_triangle` (and
  ideally share the fix with `raster_triangle`), or scale the epsilon by
  edge length so it is a distance tolerance. Add a large-coordinate
  (≥1024) shared-edge regression test using the counterexample above.

### B1 — Medium — `182e6a9`: surface-identity exclusion is unbounded and can vacate the strict parity gates

- Where: `src/bin/benchmark.rs:1047-1056` (base scene) and `:1895-1904`
  (`parity_metrics`), via `gbuffer_surface_agrees` (`:1663-1675`, normal
  dot `>= 0.9`). Gates affected: interior/edge MAE and interior-max at
  `:1128-1141` and `ParityMetrics::failures` `:1746-1765`; denominators use
  `.max(1)` at `:1091-1092` / `:1938-1939`.
- Evidence: excluded pixels are removed from the interior/edge sums, the
  histogram, and the interior-max tracking, but `surface_excluded` is
  only printed — nothing asserts it is small, and nothing asserts a floor
  on `interior_count`/`edge_count`. If every covered pixel mismatches on
  normals, both MAEs are `0/1 = 0` and the max diff stays `0`: all three
  strict gates pass vacuously. The realistic failure is localized, not
  total: e.g. a genuine GPU normal-transform bug affecting one cube face
  (~2% of pixels, normals rotated >25°) excludes exactly those pixels
  from the interior-max gate — the only gate that catches single-pixel
  divergence. The overall MAE (diluted to ~2% × diff) and p95 (tail
  below the 95th percentile) can both stay under their thresholds, so
  the run goes green. A NaN normal on either side is also excluded,
  because `NaN >= 0.9` is false. The stated rationale (coplanar corner,
  depths a few ulps apart) is not what the criterion checks: position/
  depth agreement is never tested, so a same-surface normal bug (positions
  identical, normals wrong) is excluded just like a genuine corner pick.
  Mitigation already present (why this is Medium, not High): the overall
  MAE/p95/coverage gates at `:1198-1205` and `:1734-1745` are computed
  over all covered pixels including excluded ones, so a wholesale
  divergence still fails.
- Minimal fix: assert `surface_excluded` is below a small bound (e.g.
  `<= max(64, compared / 100)`) and `interior_count` above a floor in
  both call sites (`bench_deferred_gpu` asserts and
  `ParityMetrics::failures`); additionally require position agreement
  (world-pos delta within the geometry cross-check's own 0.1 m scale)
  for an exclusion, so a wrong-normal/same-surface pixel is reported,
  not skipped.

### B2 — Medium — `182e6a9`: per-pixel triple-attachment GPU readback in every parity loop

- Where: `src/bin/benchmark.rs:1670` (`gbuffer_surface_agrees` calls
  `read_gbuffer_pixel` and uses only `[1]`, the normal), called per
  covered pixel at `:1047-1053` (loop `:1041-1042`, ~302k iterations) and
  `:1895-1901` (loop `:1889-1890`). `read_gbuffer_pixel`
  (`crates/render/src/gpu_deferred.rs:2914-2935`) binds the read
  framebuffer via `with_read_framebuffer` (`:5227-5238`: two
  `glGetIntegerv`, bind, restore guard) and performs three
  `glReadBuffer` + 1×1 `glReadPixels` for albedo, normal and position.
- Evidence: each covered pixel therefore costs ~8 GL calls and three
  pipeline-draining 1×1 readbacks, two of whose results are discarded.
  This runs for the base scene, every focused `run_parity` scene, the
  fog variant, and the TAA-resolved comparison — plausibly millions of
  synchronous readbacks per benchmark invocation, with the software
  G-buffer read lock also held across the loop (`:1034-1035`,
  `:1882-1883`). The measured frame times are taken before the parity
  block (`:855-863`), so the printed ms are not polluted, but wall-clock
  runtime and timeout risk are: a benchmark that stalls on per-pixel
  sync readbacks tends to get run less often, which is how parity gates
  rot. The pre-existing geometry cross-check already shows the intended
  pattern (sampled grid, `:1978-1985`); the new code removed the sampling.
- Minimal fix: add a bulk normal readback to `GpuDeferred` (one
  `glReadPixels` on the normal attachment, row-flipped once, mirroring
  `read_lighting` at `gpu_deferred.rs:2885-2911`) and index it in the
  loop; or sample the surface check on the same step-16 grid if exact
  per-pixel exclusion is not required.

### I1 — Medium — `f18934d`: trigger re-base is mode-asymmetric — Auto still fires on a held trigger, Semi eats a first press

- Where: `prologue/src/weapons.rs:626-630` (`reset_trigger_for_switch`
  unconditionally sets `trigger_latch = true`), called for both weapons
  in `switch_to_inner` (`:896-901`); `switch_to` /
  `switch_to_cancelling_reload` (`:864-872`) take no held-state argument.
  Fire-mode dispatch in `try_fire` (`:578-581`): Semi wants
  `queued_press`, Auto wants `trigger` (the latch only feeds Semi edge
  detection, `:567-571`).
- Evidence (double-fire): switch Pistol → Carbine (Rifle, Auto by
  `:128`) or back to the carbine while the trigger is held. The incoming
  carbine's latch now reads "held", but Auto ignores the latch:
  `wants = trigger = true`, and `can_fire` holds because holstered/new
  weapons sit at `fire_accum == fire_interval` (`:461-465`,
  `:425`), so the first `try_fire(aiming, true)` fires immediately —
  with no fresh press, contradicting the doc at `:618-625` ("the next
  shot needs a fresh press on both"). The new test
  `held_trigger_through_a_switch_is_not_a_fresh_press` (`:2466-2483`)
  only exercises the Semi destination; the reverse direction is untested,
  and `holstered_weapons_bank_at_most_one_shot` (`:2502-2528`) actually
  relies on held-Auto firing on re-equip.
- Evidence (eaten press): switch with the trigger up. `reset` still sets
  latch = true, but no released poll has occurred yet. If the player's
  first poll after the switch is `try_fire(..., true)` (press lands in
  the same frame as the switch, before any `try_fire(..., false)`), then
  `pressed = true && !latch = false`, `queued_press` stays false, and
  Semi returns `None` — and keeps returning `None` on every held poll
  until a release poll clears the latch (`:572-577`). Per-frame pollers
  (the mission pattern, `mission.rs:984`) recover on release+re-click;
  the first click is simply lost. The root cause is that the switch API
  cannot distinguish "held through the switch" from "pressed after the
  switch" because it never receives the held state — unlike
  `sync_trigger(held)` (`:612-616`), which exists for exactly this.
- Minimal fix: thread the held state through the switch
  (`switch_to(slot, held)` / resync with `sync_trigger(held)` after a
  successful switch) so latch = held instead of unconditional true; and
  gate Auto on a fresh press after a switch (e.g. a `trigger_blocked`
  flag set by the switch and cleared by the first released poll, with
  Auto `wants = trigger && !trigger_blocked`). Add regression tests:
  hold-through-switch to Auto must not fire; switch-with-trigger-up then
  immediate press must fire Semi on that press.

### I2 — Medium (pre-existing, retained) — `f18934d`: zero-ammo pickup still consumed, `Pickup` event contract still false at saturation

- Where: `prologue/src/weapons.rs:1120-1148` (`WeaponPickup::try_collect`,
  restructured by this commit for event routing): the already-carried
  branch takes `give_ammo`'s granted count (`:1121`) and unconditionally
  consumes the pickup (`respawn_left` at `:1141-1145`, event queued
  `:1146`) even when `granted == 0`. Contract at `:341-347` says
  "`slot` received the weapon itself when `ammo` is zero".
- Evidence: reserve at `u32::MAX` (or pickup `ammo == 0`) →
  `add_reserve` (`:497-501`) saturates and returns 0 → the player gets
  nothing, the pickup disappears for `respawn_time` (default 20 s), and
  the emitted `Pickup { ammo: 0 }` is indistinguishable from a weapon
  grant, contradicting the documented contract. This is wave-1 F3,
  already tracked in ROADMAP Next item 9; `f18934d` touched this exact
  function (event routing, `queue_event` at `:1015-1019`) without fixing
  it, so it is recorded here as retained rather than introduced.
- Minimal fix: in the already-carried branch, return `None` before
  setting `respawn_left` when `granted == 0 && self.ammo > 0`; add a
  saturated-reserve regression test asserting the pickup stays available
  and no event is queued.

### D1 — Low — `b799475`: forward-fallback pin test's non-vacuity half is tautological

- Where: `prologue/src/render.rs:2554-2577` (`forward_fallback_shader_has_no_detail_or_wrinkle_inputs`).
- Evidence: the shader-substring half is a real tripwire (it fails
  against the concurrent working-tree shader edits noted above). But the
  second half (`:2568-2576`) builds a `MaterialTextures` literal with
  `detail: 14, wrinkle: 15` and asserts those fields are non-zero —
  `assert_ne!(14, 0)` by construction. It proves nothing about
  production materials (the real non-zero path is
  `GtaMaterial::gl_textures` in `prologue/src/assets.rs:196-197`).
  Separately, the pin checks only the `PBR_FRAGMENT_SHADER` constant,
  not that `draw_textured` (`render.rs:1732`, bindings `:1756-1763`)
  actually runs that shader's program for every caller — `draw_textured`
  is `pub unsafe` and takes any `&GlProgram`; the in-repo caller
  (`:1267` with `self.pbr`, built from the constant at `:792`) is the
  only safe pairing, and nothing pins it.
- Minimal fix: replace the literal half with a material produced through
  `gl_textures()` with a preset non-zero detail/wrinkle texture id, and
  pin the program pairing (e.g. assert in `Renderer::new`'s vicinity or
  document that `draw_textured` requires the `PBR_FRAGMENT_SHADER`
  program).

---

## Deep-dive verdicts

### Inventory switch trigger re-base — double-fire / never-fire?

Both, by mode (I1). Semi: the held-through-switch double-fire is fixed
(latch = true ⇒ no fresh edge ⇒ no queued press), but the unconditional
latch also eats a genuine first press that arrives before the first
released poll after a switch made with the trigger up. It is not a
permanent never-fire for the mission's per-frame polling pattern
(`mission.rs:984` feeds `try_fire` every frame, so a release poll
clears the latch), but a caller that only polls while the trigger is
down would starve Semi indefinitely. Auto: the re-base is a no-op in
effect — `wants = trigger` ignores the latch, so a trigger held across
the switch fires the incoming Auto weapon on the first poll, banked
shot included. The commit's doc ("needs a fresh press on both",
`weapons.rs:618-619`) is therefore only half true. Note the whole
`Inventory` is still library-only (single `Mission.weapon`,
`mission.rs:167`; no `Inventory` reference in `app.rs`), so both traces
are library-contract defects pending mission wiring, not in-game
regressions today.

### Holstered fire-debt cap — legitimate rapid fire?

No change to legitimate fire. `Inventory::tick` (`weapons.rs:942-955`)
caps only `index != current` (`:951-953`); the equipped weapon's
accumulator, and with it exact long-run rate under a hitch
(`Weapon::tick`, `:512-514`), is untouched. A holstered weapon keeps
exactly one interval of credit — matching the released-trigger cap in
`Weapon::tick` and the `can_fire` threshold (`:462`) — so draw-instant
first-shot behaviour is preserved, and negative (owed) remainders are
preserved by `min`. The `holstered_weapons_bank_at_most_one_shot` test
(10 s holstered with stale latch, ≤ RPM bound + slack on re-equip) is a
fair pin. Residual (pre-existing, not counted): the cap lives only in
`Inventory::tick`; a caller ticking a holstered weapon directly through
the pub `slot_mut` escape hatch (`:831-833`) can still bank debt before
switching — the same pub-accessor class the new `give_weapon` test
itself uses to break the kind invariant. Intended-API use is sound.

### Reload-cancel event contract — every consumer?

Yes, in-repo. `cancel_reload` (`weapons.rs:484-492`) now queues
`ReloadCancelled` and drops the buffered press; the switch path calls it
only after all gates pass (`:890-892`), so blocked switches emit no
spurious event. The sole exhaustive `WeaponEvent` match
(`mission.rs:1428-1462`) was updated in this commit to discard
`ReloadCancelled` alongside Started/Finished (`:1459`) — no FX/sound,
consistent with the other reload events. A repo-wide grep finds no
other exhaustive match (tests use `contains`/`matches!`). The reload
HUD does not consume events at all: it polls `is_reloading()` /
`reload_progress()` (`app.rs:1240-1241`), and `reload_progress`
returns 1.0 when not reloading (`weapons.rs:453-459`), so a cancel is
reflected next frame regardless. Two honest caveats, neither a defect
in this commit: (1) adding a variant to pub `WeaponEvent` is a breaking
change for downstream exhaustive matches, but the crate is
`publish = false` (`prologue/Cargo.toml`); (2) the mission never calls
`cancel_reload` today (single-weapon path, Inventory unwired), so the
event currently has no event-driven consumer — it is available via
`Inventory::take_events` for the future wiring, but the "queued for
event-driven reload UI" doc (`:481`) describes a consumer that does not
exist yet. The companion `cancel_reload` semantics check out: no rounds
loaded, progress discarded (next reload restarts full — pinned by
`cancelling_a_reload_reports_it_and_discards_progress`), buffered press
dropped, double-cancel returns false with no second event.

### Benchmark per-pixel exclusion — could it hide a genuine divergence?

Yes, within bounds (B1). What still protects the run: overall MAE,
p95, coverage and geometry gates include excluded pixels, so a broad
divergence fails. What is lost: the interior/edge MAE and the
interior-max `< 0.1` asserts are precisely the strict, single-pixel
sensitivity the harness added for corner cases; exclusion removes
exactly the pixels those gates would catch, with no budget separating
"a few corner texels" from "a whole mislit face". Row flip
(`height - 1 - y`) and attachment index (`[1]` = normal,
`gpu_deferred.rs:2913-2914`) are correct — the masking risk is
criterion breadth (normal-only, no position/depth agreement, no cap,
NaN excluded), not indexing. B2 is the cost side of the same change.

---

## Verified OK (no defect found)

- **`c1edd1b` core logic:** winding normalisation before flag
  computation (`deferred.rs:2507-2514`), flags match `raster_triangle`
  (`:2421-2423`), and the min-wins owner test is sound: with the owner
  carrying the larger depth, double-write would leave the non-owner's
  smaller value in either draw order (`:5221-5251`). Parallel row bands
  are disjoint (`:2535-2536`), so the rule composes across bands.
- **`182e6a9` indexing:** software normal from the G-buffer
  (`benchmark.rs:1049`), GPU normal attachment `[1]`, bottom-up flip
  consistent at both call sites and with the pre-existing geometry
  cross-check; heights (480 / `PARITY_HEIGHT`) match the GPU
  framebuffers actually created. Thresholds themselves were not relaxed
  (edge `< 0.01`, interior `< 0.005`, max `< 0.1` unchanged).
- **`b799475` documentation accuracy at HEAD:** `PBR_FRAGMENT_SHADER`
  declares no detail/wrinkle inputs; `draw_textured` binds only units
  0/1/2 (`render.rs:1756-1763`); the deferred path does receive
  detail/wrinkle/scale/strength via `gpu_material_for_textured_range`
  (`:1650-1661`), and the forward path is genuinely reached when the
  GPU-deferred pipeline is off (`render()` fallthrough, `:1266-1270`).
  The limitation is real because ped materials can carry non-zero
  detail/wrinkle ids (`assets.rs:196-197`).
- **`f18934d` holstered cap:** see deep-dive above; equipped rapid fire
  unchanged, one-shot credit preserved.
- **`f18934d` reload-cancel:** see deep-dive above; event, press-drop,
  progress-discard and double-cancel behaviour all consistent, mission
  arm updated, HUD polling unaffected.
- **`f18934d` `give_weapon` refusal:** full inventory now returns `None`
  instead of replacing the pickup slot (`weapons.rs:974-988`); a refused
  pickup is not consumed (`try_collect` early `?` at `:1131`, pinned by
  `give_weapon_never_replaces_a_carried_weapon`). The fallback-to-first-
  empty-slot path is preserved.
- **`f18934d` pickup event routing + drop aggregation:** the event now
  rides the receiving weapon's queue (`queue_event`, `:1015-1019`,
  used at `:1146`), `Inventory::events_dropped` saturating-sums the
  per-weapon counters and survives drains (`:1007-1012`), and the
  slot-ordered (non-chronological) `take_events` semantics are now
  documented (`:990-995`). Pinned by
  `pickup_event_rides_the_receiving_weapon_and_drops_are_aggregated`.
