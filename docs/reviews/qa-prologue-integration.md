# QA Review — Prologue Integration Commits (adversarial, read-only)

Scope reviewed at HEAD (`3ac7337`), target files unmodified in the working tree:

- `3068e96` — TAA setting + VIDEO page, per-frame/resize TAA application, `audio.update_occlusion` call, pause-screen fingerprint caching.
- `f3247b2` + `641820b` — script-VM police-arrival beat and its single app-loop tick.
- `f0f3be8` — audio occlusion cache, bank reverb zone, radio bed. (Note: in this repo's log `f0f3be8` is the *audio* commit; the water pass and vehicle visuals are in `fcbbba9`. Both were reviewed.)

No source files were modified. The GPU smoke was **not** run (leader owns it).

## Test evidence (run by this review)

| Command | Result |
|---|---|
| `cargo test -p ferge-prologue --lib -- mission:: menu:: render::` | **23 passed** (beat, menu incl. VIDEO page, water). |
| `cargo test -p ow-platform --lib -- settings` | **7 passed**, incl. `temporal_aa_round_trips_through_ini`. |
| `cargo test -p ferge-prologue --test mission_tests --test level_tests` (default target dir) | Blocked: `Access is denied` removing `target\debug\ferge-prologue.exe` — the leader's concurrent smoke locks the binary. |
| Same, with `CARGO_TARGET_DIR=<temp>\opencode\qa-prologue-target` | **11 level + 7 mission tests passed**. |
| `cargo test -p ferge-prologue --lib` (full, dirty tree) | 134 passed, **1 failed**: `fx::tests::same_seed_builds_identical_buffers`. `prologue/src/fx.rs` (and 9 other files) had **pre-existing uncommitted modifications from parallel work** in this tree before this review started; `fx.rs` is untouched by all four target commits, so this failure is not attributed to them. Target files (`app.rs`, `menu.rs`, `mission.rs`, `render.rs`, `audio.rs`, `settings.rs`) were clean. |

## Summary

| # | Finding | Severity | Introduced by |
|---|---|---|---|
| 01 | `Mission.wanted` is write-only across the app boundary — HUD hardcodes 3 stars, the beat's rise to 4 is invisible | Medium | `f3247b2` (integration gap) |
| 02 | Checkpoints don't capture `wanted`/beat phase; restart from StreetShootout-or-later silently resets wanted to 0 | Medium | `f3247b2` |
| 03 | `fail()` clears the beat but not `wanted`; the teardown test never exercises the armed state | Low | `f3247b2` |
| 04 | Restart from the GAME settings page leaves `settings_open=true`; the next Esc is swallowed | Low | pre-existing, still present |
| 05 | INPUT page rows `INVERT Y` / `BINDINGS` are dead and `INVERT Y` misreports the persisted setting | Low | pre-existing |
| 06 | Water/emissive/particles GL uniform state is order-dependent; cleanup is incomplete | Low | `fcbbba9` (partial) |
| 07 | `Renderer::resize` (incl. its TAA restore) has no caller — window resize is never wired | Low | `3068e96` (dead code path) |
| 08 | Radio bed (`start_radio`) has no production caller | Low | `f0f3be8` (integration gap) |
| 09 | Pause-cache early return trusts `pause_key` without verifying the pause screen is still on the stack | Low (latent) | `3068e96` |
| 10 | Settings parsing edge cases: malformed duplicate keys, UTF-8 BOM, swallowed save errors | Low | `3068e96` / pre-existing |
| 11 | Beat opening-line truncation, silent VM-fault drop, integration drivers never tick the beat | Low | `f3247b2` |
| 12 | Occlusion: 1-frame-stale siren position; cached per-sound factor applied to new voices at new positions | Low | `3068e96` + `f0f3be8` |
| 13 | Vehicle light overlays are appended for real models too (wheels are gated, lights are not) | Low | `fcbbba9` |

Checked and **OK** (details below): TAA persistence/round-trip; per-frame TAA application does not reset history (setter is change-only); no double native emission found; beat wait/budget behavior under the fixed dt; pause fingerprint covers every current model input; menu Tab wrap across all four pages; occlusion cost is bounded by the 6-frame cache.

---

## Findings

### 01 — Medium — Scripted `wanted` never reaches the HUD

- **Where:** `prologue/src/mission.rs:195-196` (field), `:606-608` (beat writes it); `prologue/src/app.rs:643-652` (HUD state).
- **Evidence:** `Mission::wanted` is assigned by the beat (`self.wanted = level`) and asserted in unit tests, but a repo-wide search shows no reader outside `mission.rs`. The HUD stars are computed from the stage alone:

  ```rust
  wanted: match self.mission.stage {
      Stage::ColdOpen | … | Stage::Passed => 0,
      _ => 3,
  }
  ```

  So PoliceArrival shows 3 stars *before* the beat arms, and the phase-1 escalation to 4 (`mission.rs:1379-1386`, `3 + phase`) is never displayed. `Stage::Failed` also falls into `_ => 3`.
- **Fix:** Drive the HUD from state, e.g. `wanted: self.mission.wanted` (deciding explicitly what Failed/Passed should show), and add a HUD-state assertion after ticking the beat to 4. This also unmasks findings 02/03, which should be fixed together.

### 02 — Medium — Checkpoint restore loses the wanted level after PoliceArrival

- **Where:** `prologue/src/mission.rs:122-137` (`Checkpoint` has no wanted/beat field), `:404-421` (`save_checkpoint`), `:422-494` (`restart_from_checkpoint`, esp. `:470-471`, `:486-492`).
- **Evidence:** `save_checkpoint(Stage::PoliceArrival)` runs *before* `start_police_beat()` (`:350-353`), and no checkpoint stores `wanted`. Restart sets `wanted = 0; script_beat = None`, then:

  - PoliceArrival checkpoint → `enter_stage` respawns the beat, escalation replays. OK.
  - StreetShootout checkpoint → `spawn_police` rebuilds cops, but no beat respawns and wanted stays 0 for the rest of the mission (Getaway/TrainCrossing checkpoints likewise).

  Currently invisible only because of finding 01 (HUD ignores the field). The internal state contract ("wanted escalated by scripted beats", `mission.rs:195`) is broken across restart.
- **Fix:** Add `wanted: u32` to `Checkpoint`, capture it in `save_checkpoint`, restore it in `restart_from_checkpoint` (after the reset at `:470`). Add a mission test: reach wanted 4, save StreetShootout checkpoint, restart, assert `wanted == 4`.

### 03 — Low — Fail teardown leaves `wanted` stale; teardown test can't catch it

- **Where:** `prologue/src/mission.rs:497-510` (`fail()` clears `script_beat` at `:503` but not `wanted`); `:378` (`enter_stage(Failed)` is a no-op arm); test at `:1610-1623`.
- **Evidence:** Dying after phase 1 leaves `wanted == 4` on the failed mission (masked today by finding 01; note `fail()` sets the stage directly, bypassing `enter_stage` — so the only production `Failed` path is this one). The test `tick_script_stops_the_beat_when_the_mission_ends` ticks **once** (beat not yet armed, wanted still 0), enters `Failed` via `enter_stage` (a path production never takes), and asserts `wanted == 0` — it would pass even if `fail()` never touched wanted.
- **Fix:** Decide the failed-state wanted (recommend `wanted = 0` in `fail()`), and rewrite the test to tick past arming (wanted 3), call the real failure path (player death via `update`/`check_death`), then assert beat gone and wanted reset.

### 04 — Low — Escaping after a GAME-page restart swallows one Esc (pre-existing)

- **Where:** `prologue/src/menu.rs:456-460` (Restart sets `open = false`, leaves `settings_open`), `:354-358` (Esc closes the settings view first, unconditionally), `:366-368` (`!open` early return).
- **Evidence:** Sequence: pause → Tab to GAME → Enter on RESTART CHECKPOINT. `edit_item` closes the menu but `settings_open` stays `true`. The next Esc press (player intent: reopen pause) hits the settings-close branch and returns `None`; the menu does not open. A second Esc is required. Quit from GAME has the same stale flag, but the app exits.
- **Fix:** When any action closes the menu (`Restart`, `Resume`, `Quit` paths), reset `settings_open = false` (and optionally page/selection). Or gate the Esc-settings branch on `self.open`. Add a menu test reproducing the sequence.

### 05 — Low — INPUT page: INVERT Y is dead and can lie; BINDINGS is dead (pre-existing)

- **Where:** `prologue/src/menu.rs:236-250` (rows hardcoded `"OFF"` / `"DEFAULT"`), `:283-291` (`settings_item` label matching), `:404-407` (`None` → no edit); cf. `prologue/src/app.rs:182` (invert_y *is* loaded and applied at startup).
- **Evidence:** Neither label matches a `MenuItem`, so Left/Right/Enter do nothing, and the displayed `INVERT Y: OFF` disagrees with a persisted `invert_y=1` in `settings.ini`. The menu struct has no invert-y field at all, and the fingerprint (`menu.rs:322-335`) correspondingly lacks it — consistent, but the row is a false control.
- **Fix:** Either wire `invert_y` through `PauseMenu` (field + edit arm + dirty/persist in `app.rs:328-335` + fingerprint), or remove/disable the row. Same question for `BINDINGS`.

### 06 — Low — Water pass leaves PBR uniform state to draw-order luck

- **Where:** `prologue/src/render.rs:850-911` (`draw_water`), esp. setup `:880-900` vs cleanup `:906-910`; `draw_particles :805-826`; `draw_emissive :828-843`; `draw_textured :1170-1177`.
- **Evidence:** `draw_water` sets `u_roughness=0.08`, `u_metallic=0`, tint `u_base_color`, `u_alpha=1`, `u_has_specular_map=0`, `u_num_point_lights=0`, `u_albedo_map=0`, binds the water normal to unit 1 — but its cleanup resets only `u_has_normal_map` and `u_emissive` (plus GL blend/depth-mask/cull, which are handled correctly). The following passes don't fully re-specify the material:

  - `draw_particles` never sets `u_has_specular_map`/`u_alpha`/`u_num_point_lights` — it silently relies on water having run.
  - `draw_emissive` never sets `u_has_normal_map`/`u_has_specular_map`; in the forward path it runs right after `draw_textured`, so it inherits the last ped range's normal/specular flags and unit-1/2 bindings (shader samples them at `crates/render/src/shader.rs:372-377,396-398`).
  - If `draw_water` early-returns on empty water (`render.rs:851-853`), the stale `u_has_specular_map=1` from the last textured range leaks into particles and into the next frame's static/actor draws (the static pass never resets those flags either; they are only safe because water currently always runs and leaves them 0).

  In the steady state (water non-empty) this is masked, which is why it is Low — but correctness depends on pass order and a non-empty water surface rather than on each pass owning its material state.
- **Fix:** Make each blended pass set the full material state: in `draw_emissive` and `draw_particles` set `u_has_normal_map=0`, `u_has_specular_map=0`; in `draw_water`'s cleanup also restore `u_has_specular_map=0` (already the value it sets), `u_roughness`/`u_metallic`/`u_base_color`/`u_alpha` to neutral defaults, and re-bind texture unit 0 as active.

### 07 — Low — The "after resize" TAA restore is in dead code

- **Where:** `prologue/src/render.rs:488-516` (`resize`, TAA restore at `:508`); per-frame sync at `:571-576`.
- **Evidence:** `Renderer::resize` has **zero callers** in the repo (search for `.resize(` finds none for this type; the app never compares `client_size()` against the renderer size). Window resizing therefore still leaves the deferred targets at startup size (pre-existing). The commit's resize hook is correct code in an unreachable path — and redundant, since `render()` re-applies `self.taa` every frame, which would resync a replaced pipeline anyway.
- **Fix:** Either wire it (`step()` already reads `client_size()` at `app.rs:402`; call `renderer.resize(w,h)` on change) or drop the claim. Note the same-size early return at `render.rs:498-504` doesn't need a TAA re-apply for the same per-frame reason.

### 08 — Low — Radio bed is never started in the game

- **Where:** `prologue/src/audio.rs:543-557` (`start_radio`), `:325` (radio sound registered at startup); only caller is the unit test at `:890-904`. The beat's "POLICE RADIO:" line (`mission.rs:1428`) is subtitle text only — there is no radio `Sound` variant.
- **Evidence:** Repo-wide search: no production call to `start_radio`/`stop_radio`. `f0f3be8`'s "radio wiring" is library-only. (The bank reverb zone, by contrast, *is* live: registered in `Audio::new` at `audio.rs:327`; its setter at `:519` is unused but harmless.)
- **Fix:** Call `start_radio()` at the intended mission moment (e.g. PoliceArrival/Getaway) and `stop_radio()` on fail/pass, or remove the dead surface.

### 09 — Low (latent) — Pause cache trusts `pause_key` without checking the stack

- **Where:** `prologue/src/app.rs:467-487` (`sync_pause_screen`), esp. the early return at `:477-479`.
- **Evidence:** If `(fingerprint, viewport)` matches `pause_key`, the function returns without verifying `ui.current()` is still the "pause" screen. Today nothing else pushes/pops the stack (only this function does), so it cannot trigger yet — but the pre-commit code rebuilt-and-compared every frame and would have recovered from any external pop. The cache should assert its invariant: `if self.pause_key == … && ui.current().is_some_and(|s| s.name == "pause") { return; }`. (The fingerprint itself is complete — see "Checked OK".)
- **Fix:** Add the `current` check to the early return.

### 10 — Low — Settings parsing/persistence edges around the new `taa` key

- **Where:** `crates/platform/src/settings.rs:281-283`, `:327-333`, `:220-227`; `prologue/src/app.rs:334`, `:272`.
- **Evidence:**
  1. **Malformed duplicate keys:** `taa=1` followed by `taa=maybe` keeps `true` (`unwrap_or(settings.video.taa)` keeps the *current* value, not the default). The new test (`settings.rs:467-469`) only covers a single malformed key, where current == default, and its comment ("keeps the default") overstates the semantics. Same pattern as all other bools — decide and document one behavior, add a duplicate-key test.
  2. **BOM:** `from_ini` strips `;`/`#` comments and trims, but a UTF-8 BOM before the first `[section]` makes `strip_prefix('[')` fail, silently dropping that section's keys (including `taa=1` under a BOM'd `[video]`). Applies to all keys, not just the new one.
  3. **Swallowed save errors:** `let _ = self.settings.save(...)` (`app.rs:334`, `:272`) — a failed write leaves the in-session TAA toggle applied (renderer is set before the save) with no signal that it won't persist. Pre-existing for all settings.
- **Fix:** Strip a leading `\u{FEFF}` in `from_ini`; add duplicate-key tests pinning the chosen malformed semantics; log save failures at least once.

### 11 — Low — Beat: opening line truncated by design mismatch; faults are silent; integration drivers bypass the beat

- **Where:** `prologue/src/mission.rs:352` vs `:596-599`; `:588-617` (`tick_script`); `prologue/tests/mission_tests.rs:34-41` (and `:144,161,206`).
- **Evidence:**
  - The arm delay is 1.0 s ("Let the stage's opening line play", `:596`) but Brad's opening subtitle lasts 3.0 s (`:352`); the POLICE RADIO line overwrites it at ~1 s. Narrative-only.
  - If the VM faults or the stage leaves `is_playing`, the beat is dropped with no log: `ScriptVm::tick` maps faults to `Done` (`crates/gameplay/src/script.rs:1376-1393`) and `tick_script` discards a finished/non-playing beat without inspecting `last_error`. For a hardcoded internal program this is acceptable but invisible when it breaks.
  - All full-playthrough test drivers call `mission.update(...)` only — never `tick_script` — so `mission_tests` pass even if the app-loop tick (`app.rs:370`) were removed. The beat is covered only by the in-module unit tests with manual tick loops (`mission.rs:1501-1623`), which is good coverage of the VM/bridge but not of the app ordering (update → tick_script → apply_events) or pause gating.
- **Fix:** Arm at ≥3 s or shorten the opening line; `eprintln!` the VM `last_error` when a beat ends abnormally; add `tick_script` to the `play()` drivers and assert `wanted == 4` at Passed in `mission_plays_through_every_stage`.

### 12 — Low — Occlusion: siren raycast uses last frame's position; new voices inherit a stale per-sound factor

- **Where:** `prologue/src/app.rs:699-710` (`update_audio` order), `prologue/src/audio.rs:130-139` (`track`), `:435-438` (`play_at` applies cached factor), `:389-407` (`update_occlusion`).
- **Evidence:** The per-frame call itself is fine (see Checked OK), but: (a) `update_occlusion` runs *before* `set_loop_position(Siren, …)` each frame, so the siren raycast is always one frame behind the emitted voice position; (b) `track()` updates position without clearing `last_ray_frame`, and `play_at` immediately applies the cached factor for that `Sound` — a one-shot fired from a new position (e.g. the next Explosion) starts with the previous source's occlusion for up to `OCCLUSION_REFRESH_FRAMES` (6) frames. The cache is keyed by `Sound`, matching the mixer's per-sound-id occlusion (`crates/audio/src/audio_system.rs:563-570`), so this is a staleness window, not misrouting.
- **Fix:** Move `set_loop_position` calls above `update_occlusion` in `update_audio`; in `track()`, reset `last_ray_frame = None` when the position moved materially since the last ray (or force a ray on `play_at`).

### 13 — Low — Vehicle light overlays assume procedural-body dimensions for all models

- **Where:** `prologue/src/vehicles.rs:186-206` (`build`), `:283+` (`append_lights`).
- **Evidence:** `append_wheels` is gated on `model.procedural` (real models keep their baked wheels), but `append_lights` runs unconditionally at fixed local offsets (±0.62, y 0.72, z ±2.3) tuned to the procedural silhouette. On real GTA models those boxes/ground bands may float or sink into the bodywork. The unit tests only exercise the procedural `Car::suv` (`vehicles.rs` tests). Minor related note: `headlights_on` defaults to `true` (`vehicles.rs:84`) and is overwritten at the end of `Mission::update` (`mission.rs:566-573`) — except on the `Failed` early return (`mission.rs:531-534`), so a failed mission keeps the last headlight state.
- **Fix:** Gate `append_lights` on `procedural` like the wheels, or drive offsets from per-model data. The leader's GPU smoke should eyeball real-model police/SUV lamp placement.

---

## Checked OK (hunted, no defect found)

**TAA persistence & history.**
`video.taa` defaults off (`settings.rs:41`), serializes (`:191`), parses via the shared `parse_bool` (`:281-283`, `:327-333`: `1/true/yes/on` → true). Toggle path is end-to-end in one frame: menu edit sets `dirty` (`menu.rs:467-472`) → `app.rs:328-335` copies `menu.taa` into settings, calls `renderer.set_taa_enabled`, saves. Startup applies the loaded value before the first frame (`app.rs:177-178`). The per-frame re-apply in `Renderer::render` (`render.rs:574-576`) is safe because `GpuDeferred::set_taa_enabled` (`crates/render/src/gpu_deferred.rs:1350-1356`) only resets jitter/history *on change*; likewise the docs' "calling with the current value is a no-op" holds. Caveat: finding 07 (resize path unreachable) and the forward path ignores TAA entirely (`render.rs:589` gate) — if the deferred pipeline failed to create, the toggle silently does nothing visually.

**No double emission / beat ordering.**
Single production call site (`app.rs:370`). The bridge holds single-slot `Option`s drained with `take()` once per `manager.update` (`mission.rs:600-612`), and the VM program yields at `WaitUntilCondition`/`WaitSeconds` between phases (`crates/gameplay/src/script.rs:1510-1541`, fiber waits `:135-178`), so each native fires exactly once — confirmed by `police_beat_*` tests, including a 4-instruction budget-slice test (`mission.rs:1552-1568`) and a post-completion no-op recheck (`:1513-1516`). Ordering vs `mission.update` (`app.rs:367-371`) is benign at the fixed dt: the beat finishes ≈1.5 s into a 5 s stage (`mission.rs:808-810`), and same-frame death pre-empts the beat because `fail()` clears it inside `update` before `tick_script` runs. Pause gating is consistent: with the menu open neither `update` nor `tick_script` runs, so VM time and `stage_time` freeze together. Restart teardown is correct in ordering: restart clears beat+wanted (`mission.rs:470-471`) before `enter_stage` respawns for a PoliceArrival checkpoint.

**Pause fingerprint completeness.**
Every input to `PauseMenu::model` (`menu.rs:496-550`) is in `MenuFingerprint` (`:322-335`): `selected`, `settings_open/page/selected`, volume/muted/sensitivity/taа bits, `restart_enabled`; plus viewport in the app key (`app.rs:477`). Fade alpha is *not* baked into the retained tree — it's applied per frame at draw (`app.rs:409-414`), so excluding the tween is correct. Pointer hover goes through `set_selected` before `sync_pause_screen` (`app.rs:406-407`), so hover changes rebuild the same frame. (Raw-vs-clamped indices only ever cause extra rebuilds, never staleness.) The one latent gap is finding 09.

**Menu navigation, four pages.**
Tab cycles AUDIO → VIDEO → INPUT → GAME with wrap, Shift-Tab backwards (`menu.rs:370-386`, router in `ui.rs:2171-2186`); the updated test walks all four pages (`menu.rs:702-733`). VIDEO has a single row, so Up/Down wrap in place and page switches clamp the row cursor correctly. Settings rows route edits through the same `edit_item` as the main list, including the new `TemporalAa` arm (`menu.rs:467-472`); `MENU_ITEMS` still excludes it, so it can't leak into main-list navigation or the model rows. (Findings 04/05 are the exceptions.)

**Occlusion & radio cost.**
`update_occlusion` per frame is cheap by construction: `OcclusionCache::advance` (`audio.rs:156-188`) raycasts each tracked sound at most every `OCCLUSION_REFRESH_FRAMES = 6` (`audio.rs:97`), the source set is bounded by the 10-entry `Sound` enum, and changed factors are the only mixer writes. Listener is set immediately before the update (`app.rs:701-702`). No per-frame radio work exists because radio is never started (finding 08). When paused, `update_audio` is skipped, so occlusion TTLs freeze with game time — intended.

**Water state cleanup (the parts that are right).**
`draw_water` correctly restores depth mask, blend mode, and culling, and clears `u_has_normal_map`/`u_emissive` (`render.rs:906-910`); the preceding `fcbbba9` change also added `u_has_normal_map=0` to `draw_particles` (`:814`). Water verts are rebuilt per frame from a shore field that is fully recomputed on `upload_level` (`apply_shore` overwrites depth/foam, `render.rs:170-191`), so level-dirty re-uploads don't accumulate stale foam. Remaining gaps are finding 06.
