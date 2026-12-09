# QA Review — Prologue v2 (adversarial, read-only)

Scope: `daca298` (live wanted HUD, checkpoint wanted, fail teardown, real
INVERT Y, settings-view reset, save-error logging, BOM-tolerant settings)
in `prologue/src/{mission,app,hud,menu,render}.rs` and
`crates/platform/src/settings.rs`, plus the weapons merge `fbfedb9` where
mission interacts with it.

Note on HEAD during review: commit `ad95c09` ("drive mission shooting
through the weapon VM — try_fire, hitscan and weapon events") landed in
this tree while the review was running. It is the mission-side integration
of `fbfedb9` and is included below; citations for `mission.rs` are to the
`ad95c09` tree. The `daca298` files above were otherwise clean. Other
uncommitted parallel work (`handling.rs`, `actors.rs`, `collision.rs`,
`level.rs`, `level_data.rs`) was left untouched and is not attributed here.

No source files were modified. The GPU smoke was **not** run.

## Test evidence (run by this review)

| Command | Result |
|---|---|
| `cargo test -p ferge-prologue --lib` | **166 passed** |
| `cargo test -p ow-platform` | **65 passed** (+0 doc-tests) |
| `cargo test -p ferge-prologue --test mission_tests --test level_tests` | **7 mission + 11 level passed** |
| Targeted: `checkpoint_restores_the_scripted_wanted_level`, `police_arrival_checkpoint_restarts_the_beat`, `failing_the_mission_tears_down_the_beat_and_clears_wanted`, `restart_from_settings_closes_the_settings_view`, `input_settings_page_reflects_and_toggles_invert_y`, `wanted_stars_follow_the_live_level_and_hide_on_end_screens` | **6 passed** |

## Verdict

The `daca298` fixes are correct on every checklist item. **No Critical,
High or Medium regression found.** Remaining items are Low/Info edges,
two of them pre-existing residuals (`Renderer::resize` reachability,
integration-test drivers), documented per finding below.

| # | Finding | Severity |
|---|---|---|
| F1 | Non-finite float duplicates break "last valid wins" in settings parsing | Low |
| F2 | Beat→StreetShootout checkpoint capture relies on beat timing, not an invariant | Low (latent) |
| F3 | `fail()` leaves subtitle/interact prompt frozen on the fail screen | Low (pre-existing) |
| F4 | `Renderer::resize` still has no production caller (TAA-restore removal itself is safe) | Low (pre-existing) |
| F5 | Mission integration drivers never call `tick_script` | Low (test gap) |
| F6 | Finished/faulted script beat is dropped without logging `last_error` | Low (residual) |
| I1 | Weapon `DryFire`/`ReloadStarted`/`ReloadFinished` events are drained but silent; recoil-gate sync nit | Info |
| I2 | Minor residuals: `Mission.wanted` stays 4 on Passed (HUD gates it); `PauseMenu::new` invert-Y footgun; Shift-Tab-open ignores Shift | Info |

---

## Findings

### F1 — Low — Non-finite float duplicates override the last valid setting value with the default

- **Where:** `crates/platform/src/settings.rs:215-222` (documented
  "last *valid* duplicate wins"), float arms `:282-285`, `:290-303`,
  `:308-311`, `:316-319`; `sanitized()` call at `:329`;
  `clamp_finite` at `:341-347`.
- **Evidence:** Every float arm assigns on `value.parse::<f32>() == Ok(..)`.
  Rust's `f32` parser accepts `NaN`, `inf`, `-inf` (and overflows such as
  `1e999` to infinity), so `master_volume=0.5\nmaster_volume=NaN` assigns
  `NaN`, replacing the valid `0.5`. `sanitized()` then maps non-finite
  values to the *hardcoded default* (`0.8` via `clamp_finite`), not back
  to the previous valid duplicate. Bool/enum/int arms do keep the last
  valid value on parse failure (`:257-259`, `:248-250`, `:252-255`), and
  the new tests (`:478-486`, `:497-503`) only cover bool duplicates and a
  *single* non-finite assignment (where previous == default, so the
  fallback is indistinguishable).
- **Fix:** Guard the float arms with `if let Ok(v) = … && v.is_finite()`
  (or a small `parse_finite` helper) so non-finite text is treated like
  any other malformed value. Add duplicate tests:
  `master_volume=0.5` then `NaN` stays `0.5`; `render_scale=1.5` then
  `inf` stays `1.5`.

### F2 — Low (latent) — StreetShootout checkpoint capture depends on the beat having finished by timing, not on a stage invariant

- **Where:** `prologue/src/mission.rs:363-371` (`enter_stage(StreetShootout)`
  saves the checkpoint, does not touch `script_beat`); `:828-830`
  (transition at `stage_time > 5.0`, inside `update`); `:412-429`
  (`save_checkpoint` snapshots only `self.wanted`);
  `prologue/src/app.rs:368-374` (same-frame order: `mission.update` →
  `tick_script` → `apply_events`).
- **Evidence:** The checkpoint that carries `wanted=4` is captured in
  `update_police_arrival` at 5 s, *before* that frame's `tick_script`.
  The invariant "beat done, wanted stable" holds only by timing: arm at
  manager-time ≥1.0 s (`:617-619`), phase wait 0.5 s (`:1475-1476`),
  finishes ≈1.5 s into the 5 s stage at `FIXED_DT` with default budget
  1024 (`crates/gameplay/src/script.rs:294`) vs a ~15-instruction phase.
  It is unreachable in production today (app ticks update/tick 1:1;
  pause freezes both together). But nothing enforces it: if
  `tick_script` ever lagged `update` (skipped frames, a coarser caller
  dt, extreme budget slicing), the checkpoint could capture `wanted=3`,
  the still-live beat would then raise the HUD to 4 in StreetShootout,
  and a later death would silently restore 3 with no beat to replay.
  Relatedly the `Passed`/`Failed` arms of `enter_stage` (`:381-386`)
  are empty, so a beat survives stage entry until the next
  `tick_script` drops it via the `!is_playing` guard (`:609-614`) —
  production `Failed` goes through `fail()` and is fine.
- **Fix:** Make it invariant instead of timing: in `enter_stage`, clear
  `script_beat` for every stage except `PoliceArrival` (or drain/finish
  the beat before saving a post-beat checkpoint). Add a unit test that
  enters `StreetShootout` with a live beat and asserts the beat is gone
  and the captured checkpoint wanted equals the live wanted.

### F3 — Low (pre-existing) — Fail teardown leaves the last subtitle (and prompt) frozen on the fail screen

- **Where:** `prologue/src/mission.rs:508-524` (`fail()` clears beat and
  wanted, but not `subtitle`/`subtitle_time`/`interact_prompt`);
  `prologue/src/app.rs:369-372` (when failed, `mission.update` is skipped,
  so even the subtitle decay at `mission.rs:539-542` never runs);
  `prologue/src/hud.rs:528-550` (subtitle/prompt drawn at bottom/centre,
  outside the 480×168 centred fail panel at `ui.rs:2281-2316`, drawn
  after the HUD at `app.rs:591-607`).
- **Evidence:** Die within a subtitle's 3 s window (e.g. beat phase-1
  line at ≈1.5 s, killed by spawned cops) and the line stays on screen
  indefinitely behind/below "MISSION FAILED" until restart. The wanted
  and beat parts of teardown are correct (checked OK below); only the
  text residue was never cleared. Restart mostly masks it because
  `enter_stage` calls `say()` for most stages.
- **Fix:** In `fail()`, also `self.subtitle.clear(); self.subtitle_time = 0.0;
  self.interact_prompt = None;`

### F4 — Low (pre-existing) — `Renderer::resize` remains unreachable; the TAA-restore removal itself is safe and documented

- **Where:** `prologue/src/render.rs:488-514` (removal + comment at
  `:506-507`); per-frame re-apply at `:569-574`; `set_taa_enabled` at
  `:521-526`; `crates/render/src/gpu_deferred.rs:1325` (fresh pipeline
  starts `taa_enabled=false`), `:1350-1356` (setter is change-only).
- **Evidence:** Removal is a no-op in effect: a fresh `GpuDeferred`
  starts TAA-off with no history, and `Renderer::render` re-applies
  `self.taa` before every deferred frame, so the first post-resize
  frame enables TAA exactly as the deleted restore did (old code would
  also have started frame 0 with empty history). The comment accurately
  documents this. **However**, `Renderer::resize` still has zero
  production callers (repo search for `.resize(` finds none for this
  type; `app.rs` reads `client_size()` at `:405` for overlays but never
  compares/calls resize), so window resize still leaves deferred
  targets at startup size. Unchanged by `daca298`; flagged so the
  removal isn't mistaken for resize support.
- **Fix:** Wire it (`step()` already has `client_size()`; call
  `renderer.resize(w, h)` on change before `render`) or drop the claim.

### F5 — Low (test gap, residual) — Integration playthrough drivers never tick the script beat

- **Where:** `prologue/tests/mission_tests.rs:26-42` (`play()`), `:144`,
  `:161`, `:206` — all call `mission.update(...)` only.
- **Evidence:** `mission_plays_through_every_stage` passes with
  `mission.wanted == 0` internally because the beat is never ticked;
  removing the app's `tick_script` call (`app.rs:373`) would not fail
  any integration test. The beat/checkpoint/fail behaviour itself is
  well covered by the in-module unit tests with manual tick loops
  (`mission.rs:1653-1777`), but the production ordering
  update → tick_script → apply_events and pause gating
  (`app.rs:356-374`) have no end-to-end assertion.
- **Fix:** Mirror the app order in `play()` (update, then
  `tick_script(FIXED_DT, &mut events)`, sharing the events vec) and
  assert `mission.wanted == 4` once `StreetShootout` is reached. Add a
  double death→restart cycle assertion while there (today's tests cover
  one cycle; the code is safe by Option-replacement, see Checked OK).

### F6 — Low (residual) — A faulted/finished beat disappears silently

- **Where:** `prologue/src/mission.rs:634-636` (beat kept only while
  `active_fiber_count() > 0`; `last_error` never inspected);
  `crates/gameplay/src/script.rs:1376-1393` (faults map to `Done`),
  `:230-231` (finished fibers are retained-out, taking the VM error
  with them).
- **Evidence:** If the hardcoded beat ever faulted, wanted would stay
  0 for the whole shootout with no log line. Unchanged by `daca298`
  (pre-existing observation from the previous QA round).
- **Fix:** Before dropping the beat, log `beat.manager` VM
  `last_error` if present (e.g. `eprintln!("[MISSION] script beat ended: …")`).

### I1 — Info — Weapon event/recoil residuals in the `ad95c09` mission integration

- **Where:** `prologue/src/mission.rs:1268-1300` (`push_weapon_event`
  discards `DryFire`/`ReloadStarted`/`ReloadFinished` at `:1296-1298`,
  documented "no dedicated FX/audio yet"); `:573-577` (recoil delta
  gated on `!in_vehicle && mode != Cutscene`, while the spring keeps
  ticking in `weapon.tick` at `:553`).
- **Evidence:** The integration is otherwise faithful: `try_fire`
  every shootout frame (`:843-848`), typed `hitscan` with falloff
  applied exactly once (`:1245-1257`, `weapons.rs:614-637`), events
  drained each shot (`:1260-1265`), spring-delta recoil (`:1302-1316`).
  Consequences are cosmetic/latent only: dry-fire and reload completion
  are silent (also true pre-merge), reload events queued outside the
  shootout are drained-into-void later (queue is bounded at
  `weapons.rs:474-479`), and `applied_recoil` is not re-synced while
  the gate is closed — unreachable today (no exit-vehicle path;
  restart resets both weapon and `applied_recoil` at `:458-461`), but a
  future exit-vehicle/cutscene-resume path would snap by the residual.
- **Fix:** Map `DryFire`/reload events to sounds when variants exist;
  when gated, set `applied_recoil = weapon.recoil_offset()` without
  applying it to the camera.

### I2 — Info — Minor residuals

- `Mission.wanted` is not zeroed by `enter_stage(Passed)`
  (`mission.rs:381-385`); the end-screen 0 is produced by HUD gating
  (`app.rs:646-647`), not by state. Correct per spec ("HUD stars are 0
  on end screens"), but any future direct reader of `Mission.wanted`
  must gate on `stage.is_playing()` the same way. Zeroing in the
  `Passed` arm would make `fail()`/`Passed` symmetric.
- `PauseMenu::new` hardcodes `invert_y=false` (`menu.rs:143`, same
  pattern as `taa`); the sole production caller sets it right after
  construction (`app.rs:177-178`). Safe today, but a constructor
  parameter would prevent re-introducing the "displays OFF, stored ON"
  class of bug.
- Shift-Tab *opening* the settings from the main list ignores Shift
  and lands on AUDIO (`menu.rs:383-397`); wrap-backwards only applies
  once settings are open (tested at `:723-753`). One-line fix if
  symmetric opening is wanted.

---

## Checked OK (hunted, no defect found)

**HUD wanted is live, clamped, and end-screen-gated; no other HUD state moved.**
`hud::wanted_stars(playing, wanted)` (`hud.rs:228-236`) returns
`wanted.min(5)` while playing and 0 otherwise; `app.rs:646-647` feeds it
`stage.is_playing() && mission.wanted`, so Passed/Failed show none even
though `Mission.wanted` itself is only zeroed by `fail()`. The retained
panel renders `*`×`min(wanted,5)` (`ui.rs:2407-2411`) and the HUD cache
key includes `wanted` (`ui.rs:2510,2536`), so a 3→4 escalation rebuilds
the same frame. The `daca298` diff touches no other `hud_state` field;
all 166 lib tests (incl. HUD/UI panels) pass. Triple clamp overall: beat
native clamps 0..5 (`mission.rs:1501`), `wanted_stars` min 5, UI min 5.

**Checkpoint capture/restore of wanted.**
`Checkpoint.wanted` (`mission.rs:137-140`) is captured in
`save_checkpoint` (`:428`) on stage entry only. PoliceArrival saves
*before* `start_police_beat()` (`:359-361`), so its checkpoint carries
0 and restart replays the beat; StreetShootout/Getaway/TrainCrossing
save after the beat, carrying 4. `restart_from_checkpoint` restores
`wanted = cp.wanted` and `script_beat = None` *before* `enter_stage`
(`:481-482,503`), so PoliceArrival respawns a fresh beat, later stages
restore the level with no beat. Death/restart cycles cannot leak beat
state: `script_beat` is a single `Option` — cleared by `restart` and
`fail()`, replaced (dropping the old manager/bridge) by
`start_police_beat` (`:646`); test-covered for both checkpoint kinds
(`:1722-1777`). Subject only to the timing invariant in F2.

**fail() teardown + no resurrection.**
`fail()` (`mission.rs:508-524`) guards `!is_playing`, sets stage
directly (bypassing `enter_stage`), clears `script_beat` and
`wanted=0`, logs, and emits Impact + stop Siren/Wind. Further ticks
cannot resurrect either: with the beat gone `tick_script` is a no-op
(`:609-611`), and even if a beat survived, the `!is_playing` guard
drops it (`:612-614`). App order makes same-frame death pre-empt the
beat (fail happens inside `update`, tick runs after). The rewritten
test (`:1692-1719`) now ticks to wanted=3, kills via the real
`check_death` path, and asserts 60 further ticks stay at 0 — it would
catch a regression of the fix. (Post-fail cop shots in the same
`update_cops` loop are harmless: `Player::damage` returns false once
dead, `fail()`'s guard prevents duplicate logs.)

**Menu: settings view closes on Resume/Restart/Quit; Esc reopens.**
`close_menu()` (`menu.rs:175-184`) clears `open`, `settings_open`, and
resets page/row; all three `edit_item` actions use it (`:441,471,477`).
Esc from settings still closes only the settings view first
(`:367-371`), Esc from the main list toggles open (`:372-377`) — with
`settings_open` cleared by `close_menu`, the next Esc opens the menu
instead of being swallowed (tested `:851-878`). Resume has no settings
row (GAME page exposes Restart/Quit only), so its close path is
exercised from the main list; same function, same guarantee.

**INVERT Y is real end-to-end.**
Display reads the field (`menu.rs:255-260`, `"ON"`/`"OFF"`), the row
routes by label to `MenuItem::InvertY` (`:296-303`) and toggles +
dirties (`:487-492`); the fingerprint tracks it (`:345`) so the
retained screen rebuilds the same frame. App startup loads it into
both menu and input (`app.rs:178,183`); on dirty, settings + input +
persist are applied together (`app.rs:329-338`); serialization is
`invert_y={0,1}` (`settings.rs:201`), parse via `parse_bool`
(`:313-315`). The toggle frame's already-sampled `PlayerInput` can't
move the camera with the stale setting because the menu-open frame
skips simulation (`app.rs:356`). `InputState` applies it as pitch sign
(`input.rs:76-78,101`). Tested at `menu.rs:821-849`.

**BINDINGS removal is clean.** INPUT page is now a single MOUSE section
with sensitivity + INVERT Y (`menu.rs:241-264`); no `BINDINGS`/
`KEYBOARD` string remains in `prologue/src` product code (the
`ui.rs:3983` hit is a generic router test fixture).

**Tab wrap across the four pages.** Pages are AUDIO/VIDEO/INPUT/GAME
(`menu.rs:190-283`); router wraps modulo page count both directions
with row clamping for shorter pages (`ui.rs:2147-2186`). Tested
0→1→2→3→0 and Shift-Tab 0→3 (`menu.rs:723-753`); see I2 for the
open-with-Shift nit.

**Settings BOM / duplicates / save logging.**
A single leading U+FEFF is stripped before parsing (`settings.rs:222`),
covering the real hand-edited-file case (test `:488-495`). Bool/int/enum
duplicates keep the last *valid* value (`:478-486`) — the float
non-finite exception is F1. No swallowed saves remain in the app:
both former `let _ = save` sites now go through `persist_settings()`
(`app.rs:692-700`), which `eprintln!`s path + error; call sites are the
dirty-frame persist (`:337`) and exit persist (`:272-274`). Settings
are applied in-session before the save attempt, so a failed write
degrades to "won't persist" with a visible log, not silent divergence.

**Renderer TAA resize removal.** Safe and documented — see F4.
Per-frame re-apply (`render.rs:572-574`) + change-only setter
(`gpu_deferred.rs:1350-1356`) is equivalent to the deleted restore.

**tick_script / apply_events ordering, budget and waits under real dt.**
Single production call site (`app.rs:373`): `mission.update(dt)` →
`tick_script(dt, &mut events)` → one `apply_events` (`:368-374`), so
beat Shake/subtitle events append after same-frame update events and
apply in order before render. Death in `update` pre-empts the beat
(F2/checkpoint notes above); entering PoliceArrival ticks the fresh
beat once the same frame (arm check is pre-update, `mission.rs:617`,
so arming lands one frame after manager-time crosses 1.0 s).
Simulation dt is the constant `FIXED_DT` (`lib.rs:41`, `app.rs:316`) —
wall-clock load slows both `stage_time` and manager time together
rather than diverging them; pause freezes both (neither runs while
the menu is open). `WaitSeconds` decrements by the same dt
(`script.rs:145-151,219-222`); WaitUntil re-entry costs one extra
frame per phase (covered by `mission.rs:1616-1632`). Default budget
1024 ≫ program length, so no slicing in production; the budget-4 test
(`:1634-1650`) proves resumable slicing with natives firing exactly
once, drained per tick through the single-slot bridge (`:622-632`) —
two phases can't land in one update because `WaitSeconds` intervenes.
