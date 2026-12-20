# QA item 21 re-audit - mission, weapons and prologue-v2 findings at HEAD

Independent re-audit of the ROADMAP item-21 remainder
(`docs/ROADMAP.md:1008-1017`): `qa-mission-weapons.md` F1/F3-F13,
`qa-weapons.md` W06-W11 and `qa-prologue-v2.md` F1-F6 against the current tree.
Read-only: no source file was modified, only this report was written.

- **HEAD at audit:** `fddfd99` when the trace was made, `efd19a7` when this was
  written. The wave was still landing commits; among the files cited here only
  `prologue/src/app.rs` changed between `634835e` and `fddfd99`, and none of
  them changed from `fddfd99` to `efd19a7`. Line numbers are for `fddfd99`.
- **Out of scope:** `qa-mission-weapons.md` F2, `qa-weapons.md` W01-W05 (the
  package names F1/F3-F13 and W06-W11), and the GPU smoke.

## Method and limits

Every verdict was re-derived from HEAD code, not from the old review text:
read the finding, read the cited code at HEAD, then `git blame -L` the fixing
line and/or the regression test to recover its commit. Pins are named as
`test_name` (`file:line`, commit) or `code` (`file:line`, commit). Every pin in
this report was verified by grep + `git blame` against `fddfd99`.

**No test was executed for this audit.** The pins below are static evidence
(test name present in the shipped suite, blamed to the fixing commit), not
observed pass/fail. The tree carried other agents' in-progress edits in
dependencies of `ferge-prologue` while the audit ran, so a cargo run would not
have been attributable to this package. Nothing in the per-finding sections
below claims a run; the pins were later executed by W28-10 at HEAD `ffea1c4`
on 2026-12-20 - see "Observed runs" at the end of this file.

Counts: **24 findings traced - 24 CLOSED, 0 OPEN, 0 BY DESIGN** (a finding is
CLOSED when the defect no longer exists at HEAD, whether fixed outright or
fixed with a documented residual; residuals are called out per finding).

| Source | Finding | Verdict | Primary pin |
|---|---|---|---|
| qa-mission-weapons | F1 recoil give-back on restart | CLOSED | `f1f3552` |
| qa-mission-weapons | F3 checkpoint stats/reload | CLOSED | `2a9c3ae`, `fdd49ed` |
| qa-mission-weapons | F4 trigger latch outside shootout | CLOSED | `f1f3552` |
| qa-mission-weapons | F5 companion fire in Getaway | CLOSED | `f1f3552` |
| qa-mission-weapons | F6 pitch-clamp drift | CLOSED | `f1f3552` |
| qa-mission-weapons | F7 buffered semi press | CLOSED | `f1f3552` |
| qa-mission-weapons | F8 alive/in-vehicle guard | CLOSED | `f1f3552` |
| qa-mission-weapons | F9 events outside shootout | CLOSED | `f1f3552` |
| qa-mission-weapons | F10 spread/muzzle plumbing | CLOSED | `f1f3552` |
| qa-mission-weapons | F11 duplicate `LevelDirty` | CLOSED | `f1f3552` |
| qa-mission-weapons | F12 shoot pose/prompt | CLOSED | `f1f3552` |
| qa-mission-weapons | F13 zero-cop warning | CLOSED | `b72d676` |
| qa-weapons | W06 hostile inputs | CLOSED | `43179bc` |
| qa-weapons | W07 `capsule_normal` | CLOSED | `43179bc` |
| qa-weapons | W08 event queue | CLOSED | `43179bc` |
| qa-weapons | W09 settle/alternation | CLOSED | `43179bc` |
| qa-weapons | W10 bloom first-shot doc | CLOSED | `43179bc` |
| qa-weapons | W11 backward compatibility | CLOSED | `43179bc` |
| qa-prologue-v2 | F1 non-finite settings duplicates | CLOSED | `12e291d` |
| qa-prologue-v2 | F2 checkpoint capture timing | CLOSED | `f1f3552` |
| qa-prologue-v2 | F3 fail-screen subtitle residue | CLOSED | `f1f3552` |
| qa-prologue-v2 | F4 unreachable `Renderer::resize` | CLOSED | `fd064f2` |
| qa-prologue-v2 | F5 drivers never tick the script | CLOSED | `fb1a2f1` |
| qa-prologue-v2 | F6 silent faulted beat | CLOSED | `fdd49ed` |

---

## qa-mission-weapons.md

### F1 - Medium - Checkpoint restart does not give back applied recoil - CLOSED

`restart_from_checkpoint` still rebuilds the player and weapon, but it now
queues the correction instead of dropping it: `camera_aim_reset = Some(cp.yaw)`
and `camera_reset = true` (`prologue/src/mission.rs:1614-1623`). The first
update returns the recoil the camera actually absorbed and snaps the yaw:
`apply_queued_aim_reset` subtracts `camera_recoil` from `camera.pitch` and sets
`camera.yaw = yaw` (`mission.rs:2761-2774`), while `apply_recoil` re-bases its
tracking on `camera_recoil` after a gated interval (`:2735-2742`).
Pin: `checkpoint_restart_gives_back_applied_recoil_and_resets_aim`
(`mission.rs:4657`, `f1f3552`).

### F3 - Low - Checkpoint does not preserve weapon statistics / reload state - CLOSED

`Checkpoint` now carries `shots_fired`, `shots_hit` and per-slot reload
progress (`mission.rs:334-346`), captured in `save_checkpoint` (`:1407-1437`)
and restored onto the rebuilt inventory (`:1585-1610`). Pins:
`checkpoint_restart_keeps_shooting_statistics` (`:4726`, `f1f3552`),
`checkpoint_restart_resumes_an_in_progress_reload` (`:4747`, `fdd49ed`),
`checkpoint_restart_resumes_holstered_reloads_too` (`:4785`, `fdd49ed`),
`a_checkpoint_round_trips_shot_statistics_exactly` (`:4834`, `2a9c3ae`) and
`a_checkpoint_without_shot_statistics_loads_as_zero` (`:4864`, `2a9c3ae`).
Residual: bloom/`fire_accum`/trigger state are still transient by design; the
finding's consequence (0% accuracy on the Passed screen) is gone.

### F4 - Low - Trigger latch only fed in StreetShootout - CLOSED

`update` re-bases the latch every frame outside the shootout (and after a
restore): `if restored || self.stage != Stage::StreetShootout {
self.inventory.current_mut().sync_trigger(input.shoot) }`
(`mission.rs:1780-1790`); `sync_trigger` sets the latch, blocks held Auto fire
and drops buffered/dry state (`prologue/src/weapons.rs:966-979`). Pins:
`held_trigger_outside_the_shootout_does_not_fire_on_entry` (`mission.rs:4959`),
`held_trigger_through_a_death_restart_does_not_fire_on_spawn` (`:4983`) and
`synced_trigger_requires_a_fresh_press` (`weapons.rs:3044`), all `f1f3552`.

### F5 - Low - Companion gunfire leaks into Getaway - CLOSED

`update_companions` clears both `fighting` flags outside the shootout
(`mission.rs:2469-2475`), and a restart clears them too (`:1638-1639`).
Pin: `companions_stop_fighting_after_the_shootout` (`mission.rs:5029`,
`f1f3552`) - it controls that the cop takes damage in the shootout and asserts
full health in Getaway.

### F6 - Low - Pitch clamp breaks recoil telescoping - CLOSED

`apply_recoil` clamps the camera pitch and books only the delta the camera
accepted: `applied_pitch = camera.pitch - before` is what is added to
`applied_recoil`/`camera_recoil` (`mission.rs:2743-2758`). Pin:
`recoil_at_the_pitch_clamp_does_not_drift_the_aim` (`mission.rs:4706`,
`f1f3552`).

### F7 - Low (latent) - Semi buffered press has no expiry - CLOSED

The buffered press is dropped as soon as the trigger is released, in both
modes: `if !trigger { ... self.queued_press = false }`
(`weapons.rs:931-937`, documented `:912-924`). Pin:
`semi_buffered_press_is_dropped_on_release` (`weapons.rs:3022`, `f1f3552`);
`held_trigger_through_a_switch_does_not_fire_auto` (`:3948`) covers the switch
variant. The chosen contract is release-based rather than time-based, one of
the two options the finding allowed.

### F8 - Low (latent) - `try_player_shot` has no alive/in-vehicle guard - CLOSED

`try_player_shot` starts with `if !self.player.alive || self.in_vehicle {
self.inventory.current_mut().sync_trigger(trigger); return; }`
(`mission.rs:2598-2603`). Pin: `dead_or_driving_player_cannot_fire`
(`mission.rs:5062`, `f1f3552`).

### F9 - Low - Weapon events queued outside the shootout are never drained - CLOSED

`update` drains the weapon queue once per frame in every stage
(`mission.rs:1821-1829`), and the mapping comment documents the still-silent
variants (`:2707-2712`). Pin: `weapon_events_are_drained_outside_the_shootout`
(`mission.rs:5082`, `f1f3552`). Residual: `DryFire`/reload variants remain
silent (no FX/audio mapping yet), which the finding allowed if documented;
`Weapon::events_dropped` now makes overflow observable (`weapons.rs:1039-1044`).

### F10 - Low - Shot-direction plumbing duplicated; muzzle FX uses unspread direction - CLOSED

The mission now uses the spread returned by `try_fire` and derives the fired
direction before draining: `let dir = match spread { Some(spread) =>
spread_dir(forward, spread, &mut self.rng), None => forward }` then
`drain_weapon_events(origin, dir, ...)` (`mission.rs:2604-2613`); the muzzle is
placed on that ray (`:2673-2676`). Pin:
`muzzle_flash_follows_the_fired_direction` (`mission.rs:5105`, `f1f3552`).

### F11 - Low - Duplicate `LevelDirty` on vault checkpoint restart - CLOSED

`open_vault` no longer emits the event - its contract says callers own it
(`mission.rs:3596`) - and a restart pushes exactly one `LevelDirty`
(`mission.rs:1683-1685`). Pin: `vault_checkpoint_restart_uploads_the_level_once`
(`mission.rs:5147`, `f1f3552`).

### F12 - Low - Shoot presentation/input leaks outside the shootout - CLOSED

The Shoot pose is gated to the shootout (`mission.rs:2328-2336`), and the
BlowVault prompt now advertises both detonators: "PRESS [F] OR FIRE TO
DETONATE" (`:2097-2101`). Pins: `shoot_pose_only_plays_in_the_shootout`
(`:5162`) and `blow_vault_prompt_advertises_the_shoot_detonator` (`:5190`),
both `f1f3552`.

### F13 - Info - Zero-cop levels make the shootout silently skippable - CLOSED

`reconcile_police_response` keeps the graceful degradation but logs it:
`if self.cops_required == 0 && self.wanted.level() > 0 { eprintln!("[MISSION]
no cop spawn markers ...") }` (`mission.rs:2925-2932`, `b72d676`). Pin:
`empty_police_line_degrades_gracefully` (`:5206`) asserts no panic and the
"HEAD FOR THE GETAWAY TRUCK" prompt.

---

## qa-weapons.md

All six W findings were reworked in `43179bc` ("bound recoil dt, exact spring
integration, fire debt, buffered semi, auto reload and event overflow
policy"), which the qa-mission-weapons review already included but qa-weapons
(pre-`fbfedb9` only) did not. They are all re-verified at HEAD.

### W06 - Low - No validation at the public boundary - CLOSED

Hostile values are now contained at every named boundary:
`WeaponSpec::damage_at` rejects non-finite/non-positive damage and ignores an
unusable range (`weapons.rs:438-464`); `sanitized_ray` rejects non-finite
origin/dir/range and normalizes any finite non-zero direction
(`:2019-2035`); hit points/normals are made finite (`:2037-2079`); target
capsules with non-finite or non-positive radius/height are skipped
(`:2112-2121`); actor damage is capped finite and non-negative
(`shot_damage :2214-2231`, `hitscan :2246-2266`); `spread_dir` clamps spread
and returns `forward` for hostile input (`:2508-2533`); `Recoil::kick` ignores
non-finite/negative impulses and caps accumulation (`:516-533`); `bloom` is
sanitized on read and in `tick` (`:1023-1032`, `:864-866`). Pins:
`hostile_inputs_are_sanitized` (`:3125`), `ray_boundaries_reject_hostile_inputs_and_saturate_huge_ones`
(`:3172`), `spread_dir_clamps_enormous_spread_and_rejects_hostile_values`
(`:3245`), `hostile_kicks_are_capped_and_cannot_wedge_the_spring` (`:3285`),
`damage_at_rejects_negative_damage` (`:3076`), all `43179bc`.

### W07 - Low - `capsule_normal` wrong for degenerate axis hits - CLOSED

The fallback is now derived from the axis end before `-dir`: side hits use the
radial normal, cap hits return `UP`/`DOWN`, an on-axis point uses the
horizontal radial, and `-dir` is only the last resort (`weapons.rs:2143-2175`).
The entry/exit ambiguity of the truly on-axis case is documented as a
limitation (`:2143-2150`). Pin:
`capsule_normal_points_outward_on_degenerate_hits` (`:3346`, `43179bc`).

### W08 - Low - Event queue: silent overflow; impact events never queued - CLOSED

Overflow is observable: `events_dropped` counter and getter
(`weapons.rs:727-728,1039-1044,1074-1082`), with the drop-oldest policy
documented. `record_hit` now queues `Impact`/`ActorHit` from a `Hit`
(`:1066-1072`) and the module doc states it (`:12-15`). Pins:
`event_queue_drops_oldest_and_counts_drops` (`:3518`) and
`draining_events_keeps_the_weapon_queue_allocation` (`:3386`), `43179bc`.
Note: no production caller uses `record_hit` yet - the mission converts
`Hit::event()` itself (`mission.rs:2642`) - which is the documented
alternative, not a remaining defect.

### W09 - Low - Recoil settle/alternation details - CLOSED

`is_settled` checks positions and velocities (`weapons.rs:568-574`); `kick`
only advances the alternation when a finite positive yaw is applied
(`:525-533`). Pins: `recoil_settle_requires_zero_velocity` (`:3546`) and
`zero_yaw_kick_does_not_consume_alternation` (`:3556`), `43179bc`. The
velocity-space alternation remains the documented feel (`:475-479`), which the
finding only asked to confirm.

### W10 - Low - Bloom first-shot claim - CLOSED

The module doc now states the real contract: "Only the first shot from a fully
settled weapon (bloom exactly zero) keeps full base accuracy"
(`weapons.rs:11-13`). Pin: `first_shot_accuracy_only_from_zero_bloom`
(`:3570`, `43179bc`).

### W11 - Low - Backward compatibility of `fire()`/`consume_shot()` - CLOSED

Both entry points are kept (`consume_shot :881-910`, `fire :2185-2212`) and the
two damage models are now documented on the legacy type: `ShotOutcome` says
`fire` deliberately keeps the pre-merge model with no falloff and that a
silent migration changes long-range damage by up to 55%
(`weapons.rs:1991-1996`); `fire` repeats the legacy-path note
(`:2182-2184`). Wall-wins tie-breaking is the documented reading of "actors
behind a wall are never considered" (`:2091-2092`). Pin:
`legacy_fire_keeps_full_damage_while_hitscan_falls_off` (`:3584`,
`43179bc`). Residual: the bloom retune is not recorded in any doc (there is
no CHANGELOG in the repo and `fbfedb9`'s message does not mention it); that is
a documentation nit, not a behavioural defect.

---

## qa-prologue-v2.md

### F1 - Low - Non-finite float duplicates break "last valid wins" - CLOSED

Every float arm now requires a finite parse, so a later `NaN`/`inf` is treated
like any malformed value and the earlier valid duplicate stays:
`.parse::<f32>().ok().filter(|v| v.is_finite())` for all six float settings
(`crates/platform/src/settings.rs:501-536`), with `clamp_finite`
(`:683-689`) still applied by `sanitized()` (`:307-308`). Pin:
`non_finite_duplicates_keep_the_earlier_valid_value` (`settings.rs:995-1014`,
`12e291d`), which covers master/music volume, render scale and mouse
sensitivity.

### F2 - Low (latent) - Checkpoint capture relies on beat timing - CLOSED

`enter_stage` now drops any beat on a stage transition except into
PoliceArrival, before the new stage's checkpoint is saved:
`if stage != Stage::PoliceArrival { self.script_beat = None; }`
(`mission.rs:1315-1320`). Pin:
`entering_the_shootout_drops_a_live_beat_before_the_checkpoint`
(`:5221`, `f1f3552`), which enters StreetShootout with a live beat and checks
both the dropped beat and `cp.wanted == live wanted`.

### F3 - Low (pre-existing) - Fail teardown leaves subtitle/interact prompt frozen - CLOSED

`fail()` clears the text residue (`mission.rs:1720-1724`): subtitle,
subtitle time and interact prompt. Pin:
`failing_clears_the_frozen_subtitle_and_prompt` (`:5252`, `f1f3552`).

### F4 - Low (pre-existing) - `Renderer::resize` has no production caller - CLOSED

`App::present` compares the window's client size with the renderer's and
calls `self.renderer.resize(w, h)` on change (`prologue/src/app.rs:2087-2093`,
`fd064f2` "fix(prologue): wire window resize to the renderer"). The
transactional rebuild itself is covered by
`resize_commits_the_new_size_only_after_the_deferred_rebuild`
(`prologue/src/render.rs:6423`).

### F5 - Low (test gap) - Integration drivers never call `tick_script` - CLOSED

The playthrough driver now mirrors the app order, `mission.update` then
`mission.tick_script` (`prologue/tests/mission_tests.rs:38-49`), and the smoke
asserts the beat left wanted at 4 with escalations `[3, 4]` (`:392-400`).
Pin: `fb1a2f1` ("pin ... driver script ticking and mission seams").

### F6 - Low (residual) - A finished/faulted beat disappears silently - CLOSED

A faulted fiber is kept before the manager drops it
(`mission.rs:1888-1895`), classified into `BeatEnd::{Completed, Truncated,
Faulted}` and reported with the fiber name and VM error
(`:1920-1952`, `last_beat_end`). Pins:
`a_faulted_beat_names_its_fiber_and_error_instead_of_only_truncating`
(`:4168`) and `a_beat_that_stops_before_its_last_phase_is_classified_as_truncated`
(`:4139`), both `fdd49ed`.

---

## Explicit limits of this audit

- No cargo test/clippy run: pins are named tests verified present and blamed at
  HEAD, not observed results. A future run should execute at least
  `cargo test -p ferge-prologue --lib -j 2 weapons::tests::` ,
  `cargo test -p ferge-prologue --lib -j 2 mission::tests::` and
  `cargo test -p ferge-prologue -j 2 --test mission_tests` to turn the pins
  into observed passes.
- The GPU smoke was not run (not part of this package).
- HEAD moved during the audit (`634835e` -> `fddfd99`); line numbers can drift
  again with the next commit. Every finding above names its symbol or test
  name next to the line range so it can be re-located.

---

## Observed runs (W28-10, 2026-12-20, HEAD `ffea1c4`)

The static pins above were executed. The table at `:33-58` names the fixing
commit for each finding; the owning tests are the ones named in the finding
sections (each was blamed to that commit in the audit), and each is run below.
Environment: Windows, `cargo 1.100.1 (3acc79c0c 2026-11-05)`,
`rustc 1.100.1 (20ddd0171 2026-11-25)`, HEAD `ffea1c4` ("docs: the wave-27
merge record"), shared `target/`, every cargo call with `-j 2`. HEAD moved to
`ebf12cd` after these runs (`097d1b6`, `ebf12cd`); those commits touch
`prologue/src/app.rs` (its test module only), `prologue/src/hud.rs`,
`crates/animation/src/skinning.rs`, `crates/render/src/particles.rs` and
`docs/reviews/performance.md`, none of the pinned test bodies. The working
tree carried other wave agents' in-progress edits at run time
(`prologue/src/hud.rs`, `prologue/src/app.rs`,
`crates/animation/src/skinning.rs`, `crates/render/src/particles.rs`); the
pinned test bodies live in files those edits do not change. No GTA V asset was
read: the unit pins are synthetic, and `mission_tests` builds its level from
the in-tree `prologue/assets` JSON (procedural fallback) and runs headless.

All 39 commands exited 0. One transient failure is kept rather than hidden:
the first attempt of the F1, F3a and F3b commands did not compile -
``error[E0425]: cannot find function `note_primitive` in this scope`` at
`prologue/src/hud.rs:107` - because another agent was mid-edit in `hud.rs`
(the function is present in the working copy but not at HEAD). The re-run
compiled and passed; it was a build-state failure, not a test failure.

| Finding | Pin | Exact command | Result |
|---|---|---|---|
| qa-mission-weapons F1 | `checkpoint_restart_gives_back_applied_recoil_and_resets_aim` | `cargo test -p ferge-prologue --lib -j 2 -- checkpoint_restart_gives_back_applied_recoil_and_resets_aim` | OBSERVED - pass: `test mission::tests::checkpoint_restart_gives_back_applied_recoil_and_resets_aim ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.11s` |
| qa-mission-weapons F3 | `checkpoint_restart_keeps_shooting_statistics`<br>`checkpoint_restart_resumes_an_in_progress_reload`<br>`checkpoint_restart_resumes_holstered_reloads_too`<br>`a_checkpoint_round_trips_shot_statistics_exactly`<br>`a_checkpoint_without_shot_statistics_loads_as_zero` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 5/5 pass:<br>`test mission::tests::checkpoint_restart_keeps_shooting_statistics ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.15s`<br>`test mission::tests::checkpoint_restart_resumes_an_in_progress_reload ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.11s`<br>`test mission::tests::checkpoint_restart_resumes_holstered_reloads_too ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s`<br>`test mission::tests::a_checkpoint_round_trips_shot_statistics_exactly ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s`<br>`test mission::tests::a_checkpoint_without_shot_statistics_loads_as_zero ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.06s` |
| qa-mission-weapons F4 | `held_trigger_outside_the_shootout_does_not_fire_on_entry`<br>`held_trigger_through_a_death_restart_does_not_fire_on_spawn`<br>`synced_trigger_requires_a_fresh_press` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 3/3 pass:<br>`test mission::tests::held_trigger_outside_the_shootout_does_not_fire_on_entry ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s`<br>`test mission::tests::held_trigger_through_a_death_restart_does_not_fire_on_spawn ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.06s`<br>`test weapons::tests::synced_trigger_requires_a_fresh_press ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-mission-weapons F5 | `companions_stop_fighting_after_the_shootout` | `cargo test -p ferge-prologue --lib -j 2 -- companions_stop_fighting_after_the_shootout` | OBSERVED - pass: `test mission::tests::companions_stop_fighting_after_the_shootout ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.06s` |
| qa-mission-weapons F6 | `recoil_at_the_pitch_clamp_does_not_drift_the_aim` | `cargo test -p ferge-prologue --lib -j 2 -- recoil_at_the_pitch_clamp_does_not_drift_the_aim` | OBSERVED - pass: `test mission::tests::recoil_at_the_pitch_clamp_does_not_drift_the_aim ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.06s` |
| qa-mission-weapons F7 | `semi_buffered_press_is_dropped_on_release`<br>`held_trigger_through_a_switch_does_not_fire_auto` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 2/2 pass:<br>`test weapons::tests::semi_buffered_press_is_dropped_on_release ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test weapons::tests::held_trigger_through_a_switch_does_not_fire_auto ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-mission-weapons F8 | `dead_or_driving_player_cannot_fire` | `cargo test -p ferge-prologue --lib -j 2 -- dead_or_driving_player_cannot_fire` | OBSERVED - pass: `test mission::tests::dead_or_driving_player_cannot_fire ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s` |
| qa-mission-weapons F9 | `weapon_events_are_drained_outside_the_shootout` (`mission.rs` pin; the integration target has a same-named test, so `--lib` selects the audited one) | `cargo test -p ferge-prologue --lib -j 2 -- weapon_events_are_drained_outside_the_shootout` | OBSERVED - pass: `test mission::tests::weapon_events_are_drained_outside_the_shootout ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.08s` |
| qa-mission-weapons F10 | `muzzle_flash_follows_the_fired_direction` | `cargo test -p ferge-prologue --lib -j 2 -- muzzle_flash_follows_the_fired_direction` | OBSERVED - pass: `test mission::tests::muzzle_flash_follows_the_fired_direction ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s` |
| qa-mission-weapons F11 | `vault_checkpoint_restart_uploads_the_level_once` | `cargo test -p ferge-prologue --lib -j 2 -- vault_checkpoint_restart_uploads_the_level_once` | OBSERVED - pass: `test mission::tests::vault_checkpoint_restart_uploads_the_level_once ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.08s` |
| qa-mission-weapons F12 | `shoot_pose_only_plays_in_the_shootout`<br>`blow_vault_prompt_advertises_the_shoot_detonator` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 2/2 pass:<br>`test mission::tests::shoot_pose_only_plays_in_the_shootout ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s`<br>`test mission::tests::blow_vault_prompt_advertises_the_shoot_detonator ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s` |
| qa-mission-weapons F13 | `empty_police_line_degrades_gracefully` | `cargo test -p ferge-prologue --lib -j 2 -- empty_police_line_degrades_gracefully` | OBSERVED - pass: `test mission::tests::empty_police_line_degrades_gracefully ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.08s` |
| qa-weapons W06 | `hostile_inputs_are_sanitized`<br>`ray_boundaries_reject_hostile_inputs_and_saturate_huge_ones`<br>`spread_dir_clamps_enormous_spread_and_rejects_hostile_values`<br>`hostile_kicks_are_capped_and_cannot_wedge_the_spring`<br>`damage_at_rejects_negative_damage` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 5/5 pass:<br>`test weapons::tests::hostile_inputs_are_sanitized ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test weapons::tests::ray_boundaries_reject_hostile_inputs_and_saturate_huge_ones ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test weapons::tests::spread_dir_clamps_enormous_spread_and_rejects_hostile_values ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test weapons::tests::hostile_kicks_are_capped_and_cannot_wedge_the_spring ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test weapons::tests::damage_at_rejects_negative_damage ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-weapons W07 | `capsule_normal_points_outward_on_degenerate_hits` | `cargo test -p ferge-prologue --lib -j 2 -- capsule_normal_points_outward_on_degenerate_hits` | OBSERVED - pass: `test weapons::tests::capsule_normal_points_outward_on_degenerate_hits ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-weapons W08 | `event_queue_drops_oldest_and_counts_drops`<br>`draining_events_keeps_the_weapon_queue_allocation` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 2/2 pass:<br>`test weapons::tests::event_queue_drops_oldest_and_counts_drops ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test weapons::tests::draining_events_keeps_the_weapon_queue_allocation ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-weapons W09 | `recoil_settle_requires_zero_velocity`<br>`zero_yaw_kick_does_not_consume_alternation` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 2/2 pass:<br>`test weapons::tests::recoil_settle_requires_zero_velocity ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test weapons::tests::zero_yaw_kick_does_not_consume_alternation ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-weapons W10 | `first_shot_accuracy_only_from_zero_bloom` | `cargo test -p ferge-prologue --lib -j 2 -- first_shot_accuracy_only_from_zero_bloom` | OBSERVED - pass: `test weapons::tests::first_shot_accuracy_only_from_zero_bloom ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-weapons W11 | `legacy_fire_keeps_full_damage_while_hitscan_falls_off` | `cargo test -p ferge-prologue --lib -j 2 -- legacy_fire_keeps_full_damage_while_hitscan_falls_off` | OBSERVED - pass: `test weapons::tests::legacy_fire_keeps_full_damage_while_hitscan_falls_off ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |
| qa-prologue-v2 F1 | `non_finite_duplicates_keep_the_earlier_valid_value` (`ow-platform`) | `cargo test -p ow-platform -j 2 -- non_finite_duplicates_keep_the_earlier_valid_value` | OBSERVED - pass: `test settings::tests::non_finite_duplicates_keep_the_earlier_valid_value ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 153 filtered out; finished in 0.00s` (doc-test target: `test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s`) |
| qa-prologue-v2 F2 | `entering_the_shootout_drops_a_live_beat_before_the_checkpoint` | `cargo test -p ferge-prologue --lib -j 2 -- entering_the_shootout_drops_a_live_beat_before_the_checkpoint` | OBSERVED - pass: `test mission::tests::entering_the_shootout_drops_a_live_beat_before_the_checkpoint ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.13s` |
| qa-prologue-v2 F3 | `failing_clears_the_frozen_subtitle_and_prompt` | `cargo test -p ferge-prologue --lib -j 2 -- failing_clears_the_frozen_subtitle_and_prompt` | OBSERVED - pass: `test mission::tests::failing_clears_the_frozen_subtitle_and_prompt ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.07s` |
| qa-prologue-v2 F4 | `resize_commits_the_new_size_only_after_the_deferred_rebuild`<br>supplementary: `client_size_changes_are_detected` | `cargo test -p ferge-prologue --lib -j 2 -- resize_commits_the_new_size_only_after_the_deferred_rebuild`<br>`cargo test -p ferge-prologue --lib -j 2 -- app::tests::client_size_changes_are_detected` | OBSERVED - 2/2 pass:<br>`test render::tests::resize_commits_the_new_size_only_after_the_deferred_rebuild ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>`test app::tests::client_size_changes_are_detected ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s`<br>The production call site itself is code evidence, not covered by these tests: `self.renderer.resize(w, h)` at `prologue/src/app.rs:2687` (HEAD), guarded by `client_size_changed` at `:2686`. |
| qa-prologue-v2 F5 | integration driver `play()` (`prologue/tests/mission_tests.rs:38-49`) | `cargo test -p ferge-prologue -j 2 --test mission_tests` | OBSERVED - pass: `test result: ok. 30 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.09s` (includes `mission_plays_through_every_stage ... ok` and `full_playthrough_reaches_every_stage_with_the_scripted_police_beat ... ok`) |
| qa-prologue-v2 F6 | `a_faulted_beat_names_its_fiber_and_error_instead_of_only_truncating`<br>`a_beat_that_stops_before_its_last_phase_is_classified_as_truncated` | `cargo test -p ferge-prologue --lib -j 2 -- <pin>` for each pin | OBSERVED - 2/2 pass:<br>`test mission::tests::a_faulted_beat_names_its_fiber_and_error_instead_of_only_truncating ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.13s`<br>`test mission::tests::a_beat_that_stops_before_its_last_phase_is_classified_as_truncated ... ok`; `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1338 filtered out; finished in 0.00s` |

**Outcome.** 24/24 findings OBSERVED passing; none UNVERIFIABLE. The verdicts of
the audit are unchanged. The residual notes per finding (transient bloom/trigger
state on F3, silent `DryFire`/reload event variants on F9, the velocity-space
alternation on W09, the undocumented bloom retune on W11) remain as documented
above; no residual has a failing pin.

