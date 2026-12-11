# QA Mission Weapons — adversarial review

Scope: `prologue/src/mission.rs` as merged in `ad95c09` (unchanged in
`ad95c09..HEAD`), against the current weapon VM in `prologue/src/weapons.rs`
(includes follow-up `43179bc`), plus `camera.rs`, `collision.rs`,
`actors.rs`, and the event-application path in `app.rs`/`fx.rs`.

Evidence run:

- `cargo test -p ferge-prologue --lib` — **213 passed**
- `cargo test -p ferge-prologue --test mission_tests` — **7 passed**
- Targeted mission weapon tests (nearest, wall, reload, events) — **4 passed**

## Verdict

The core integration is sound: one `try_fire` per shootout frame, one
`hitscan`, one damage application, nearest-hit/wall blocking, kill/accuracy
bookkeeping for the player, and the existing FX event mapping all check out.
No panic was found for empty/dead cops, zero ammo, or a missing weapon (the
weapon is a plain value field, always rebuilt as a Rifle).

The one real gameplay defect is on checkpoint restart: recoil already applied
to the camera is **not given back** (F1). Everything else found is latent,
cosmetic, statistical, or a coverage gap.

---

## Findings

### F1 — Medium — Checkpoint restart does not give back applied recoil (and does not reset camera aim)

- `prologue/src/mission.rs:458-461` — restart replaces the weapon with a
  fresh `Weapon::new(Rifle)` and sets `applied_recoil = (0.0, 0.0)`.
- `prologue/src/mission.rs:433` — `restart_from_checkpoint(&mut self, level)`
  has no camera parameter at all, so nothing subtracts the old
  `applied_recoil` from `camera.pitch/yaw`.
- `prologue/src/app.rs:351-355` and `:361-365` — after restart the app only
  calls `camera.set_mode(CameraMode::ThirdPerson)`; `set_mode`
  (`camera.rs:83-105`) does not touch yaw/pitch.
- Normal recovery relies on the spring delta in
  `apply_recoil` (`mission.rs:1306-1318`); with a fresh weapon the offset is
  `(0,0)`, so the delta is zero forever and whatever pitch/yaw punch the
  camera had absorbed at death stays as the new baseline until the player
  mouse-corrects it. The same path also leaves camera yaw stale relative to
  the restored player facing (`cp.yaw`, `mission.rs:452`).

Evidence: code path above; there is no test covering recoil across restart.

Recommended fix: pass `&mut CameraRig` into `restart_from_checkpoint` (or
return the applied recoil + checkpoint yaw to the app) and, before clearing
`applied_recoil`, subtract it from the camera, then snap
`camera.yaw = cp.yaw` and pitch to a saved/default value (Checkpoint,
`mission.rs:122-141`, does not currently store pitch). Add a test: fire in
StreetShootout via `update`, tick until recoil is applied, restart, assert
camera pitch/yaw are back to the pre-shot values.

### F2 — Medium (coverage) — Mission weapon tests miss the risky behaviors

- `prologue/src/mission.rs:1824-1935` — the only integration tests are:
  nearest-actor (non-lethal), wall-blocks, reload-blocks-fire, and
  events-become-FX (asserted with `any(...)`, plus a blood *count*).
- Not covered at mission level: lethal kill increments `cops_killed` exactly
  once (player and companion paths), `shots_hit` on kill, headshot → `Shake`
  (`mission.rs:1288-1290`), dry-fire and empty-mag auto-reload through
  `try_player_shot`, semi/hold/release feeding, recoil applied once and
  restart give-back (F1), shooting gated off outside StreetShootout, and
  exact muzzle/sound event counts (duplication would pass today's `any`
  assertions).
- Weapon-level semantics are well tested in `weapons.rs` (semi/auto
  `:1160`, buffered semi `:1329`, dry-once `:1388`, auto reload `:1364`,
  queue overflow `:1472`), and `mission_tests.rs` covers stage progression,
  required kills, and health/stage restore — but none of the
  mission↔weapon seams above.

Recommended fix: add the listed cases in the existing `mission.rs` test
module (it already has `shooting_mission`/`test_cop` helpers), including an
`update()`-level test that `input.shoot` in a non-shootout stage leaves
`shots_fired == 0`.

### F3 — Low — Checkpoint does not preserve weapon statistics / reload state

- `Checkpoint` (`mission.rs:122-141`) stores only `magazine`/`reserve`
  (saved `:420-421`); restart builds a fresh weapon
  (`mission.rs:458-460`, counters zeroed at `weapons.rs:395-396`).
- Consequence: dying in Getaway and restarting from the Getaway checkpoint
  resets `shots_fired/shots_hit` to 0, so the Passed screen
  (`app.rs:623`, `mission.accuracy()`) reports 0% accuracy for a completed
  shootout (no firing is possible in Getaway to rebuild the stats).
  `reload_left`, bloom, `fire_accum` and trigger state are likewise dropped;
  a Getaway checkpoint taken mid-auto-reload restores `magazine == 0` with no
  reload resumed (no reload input is handled in Getaway), which is inert
  there but shows the state loss.

Recommended fix: add `shots_fired`/`shots_hit` (and optionally a
reload-in-progress flag) to `Checkpoint`, restore them onto the fresh weapon
in `restart_from_checkpoint`, and test accuracy surviving a Getaway restart.

### F4 — Low — Trigger latch is only fed in StreetShootout; held trigger fires on stage entry

- Sole `try_fire` call site is `update_shootout` (`mission.rs:843`);
  `weapon.tick` runs every non-failed stage (`mission.rs:553`). The weapon's
  trigger latch / fire-debt banking depends on that latch
  (`weapons.rs:444-446, 498-499`), so outside the shootout the latch and
  `fire_accum` freeze at their last shootout values.
- Practical effect: holding LMB through the BlowVault detonation (shoot is
  an alternate detonator, `mission.rs:771`) and the PoliceArrival cutscene
  produces an immediate Auto shot on the first shootout frame with no fresh
  press in-stage; the same happens after a death-restart (fresh latch)
  while the button is still held. One wasted round / muzzle at spawn,
  facing whatever the camera currently holds — no double-fire.

Recommended fix: add a `Weapon::sync_trigger(held)` API (set latch, clear
queued press/dry state) and call it every frame regardless of stage, or at
minimum baseline it on shootout entry. Test: hold trigger through a
synthetic stage transition, assert no shot until an actual new press.

### F5 — Low — Companion gunfire leaks into Getaway (fighting never cleared)

- `enter_stage(StreetShootout)` sets `trevor/brad.fighting = true`
  (`mission.rs:369-370`); `enter_stage(Getaway)` (`mission.rs:372-375`) does
  not clear it (only restart does, `:470-471`).
- `update_companions` runs in every stage (`mission.rs:578`) and
  `resolve_companion_shot` can still kill cops after the truck has left
  (`mission.rs:1143-1169`, `cops_killed += 1` at `:1166`), inflating the
  final kill count and emitting `Sound::Rifle` events positioned at the
  player's eye (`app.rs:778`) rather than at the companions.

Recommended fix: clear `fighting` on entering Getaway/Passed, or gate the
combat half of `update_companions` to StreetShootout while keeping
follow/steer behavior. Test: after shootout→getaway transition, a cop in LOS
of a companion takes no further damage.

### F6 — Low — Pitch clamp breaks recoil telescoping (aim drifts when firing at the clamp)

- `apply_recoil` records the full new spring offset in `applied_recoil`
  before clamping (`mission.rs:1308`), then clamps camera pitch to
  `[-1.15, 0.85]` (`mission.rs:1317`). Any pitch delta beyond the clamp is
  discarded from the camera but still booked as applied; the recovery delta
  is later applied in full, so the aim ends permanently displaced by the
  clamped excess (mouse-look clamping at `camera.rs:80` does not restore it).

Recommended fix: book only the actually-applied pitch delta
(`applied.0 += new_pitch - old_camera_pitch` after clamping). Test: set
camera pitch to 0.85, fire, settle, assert pitch returns to 0.85.

### F7 — Low (latent) — Semi buffered press has no expiry and can fire after release

- `weapons.rs:497-535`: a press during cooldown/reload is queued
  (`:501`); Semi wants = queued press regardless of current trigger
  (`:506-508`), and only Auto clears the queue on release (`:510-513`).
  There is no timestamp, so a tap during a reload can fire when the reload
  completes (up to ~2.1 s later) even if the trigger was released long
  before. Currently masked because the mission only ever equips the Auto
  Rifle (`mission.rs:254, 458`).

Recommended fix: bound the buffer (e.g. ~150 ms using weapon tick time) or
clear the queued press on release, per intended input feel; add a
release-then-ready test either way so the semantics are pinned.

### F8 — Low (latent) — `try_player_shot` has no alive/in-vehicle guard

- `try_player_shot` (`mission.rs:1217-1235`) checks neither
  `player.alive` nor `in_vehicle`; its only caller (`:843`) runs after
  `camera_on_foot`, which returns early when in a vehicle (`:962-964`) but
  does not stop the firing path. Normal stage flow prevents this (entering
  the vehicle transitions out of the shootout in the same frame), but a
  synthetic/tampered checkpoint (`StreetShootout` + `in_vehicle = true`, or
  externally cleared `alive` before `check_death` at `:580`) would fire from
  the eye along the vehicle camera.

Recommended fix: early-return in `try_player_shot` when `!self.player.alive
|| self.in_vehicle` (defense in depth, independent of caller stage).

### F9 — Low — Weapon events queued outside the shootout are never drained; dry/reload are silent

- Mapping deliberately drops `DryFire`/`ReloadStarted`/`ReloadFinished`
  (`mission.rs:1292-1296`), so an empty weapon gives no click and reloads
  have no audio cues (ammo count is the only feedback).
- Draining only happens inside `try_player_shot` (`mission.rs:1259-1262`,
  called from `:1230`), while `weapon.tick` queues `ReloadFinished`
  (`weapons.rs:459`) in every stage (`mission.rs:553`). A reload finishing
  during Getaway sits queued and is discarded when restart replaces the
  weapon. Today those are exactly the silent variants, so no visible FX is
  lost — but the queue/`events_dropped` counter (`weapons.rs:582-584`) is
  never surfaced by the mission, so any future audible mapping of these
  variants would silently lose events outside the shootout.

Recommended fix: drain weapon events once per `update` regardless of stage
(with shootout drip-feed preserved), and either map DryFire/reload to sounds
or document the silence as intended in the mapping comment.

### F10 — Low — Shot-direction plumbing is duplicated and muzzle FX uses the unspread direction

- Spread is sampled before firing (`mission.rs:1227`), the return value of
  `try_fire` is discarded (`:1228`, `is_some()`), and the sampled spread is
  used at `:1235`. Today this is bit-identical to `consume_shot`'s own
  pre-bloom sample (`weapons.rs:476`) because nothing mutates bloom between
  the two calls — but it is fragile duplication: any future change inside
  `consume_shot` silently desyncs the mission's cone from the weapon's.
- The drained muzzle event is positioned with the camera forward, not the
  fired (spread) direction: `drain_weapon_events(origin, forward, ...)`
  (`mission.rs:1230`) → `MuzzleFlash(origin + dir * 0.6, dir)`
  (`mission.rs:1275`). Offset error is ~`spread × 0.6` (≈1 cm hip-fire) —
  cosmetic only.

Recommended fix: use the spread returned by `try_fire`
(`let Some(spread) = ...`) and compute/pass the fired direction before
draining (or push the muzzle event after the direction is known).

### F11 — Low — Duplicate `LevelDirty` on vault checkpoint restart

- `restart_from_checkpoint` calls `open_vault` when `cp.vault_open`
  (`mission.rs:489-491`), which pushes `LevelDirty` (`mission.rs:1541`), and
  then unconditionally pushes a second `LevelDirty` (`mission.rs:501`).
  The app uploads the level twice per restart (`app.rs:712`).

Recommended fix: drop the unconditional push when `open_vault` already
emitted, or have `open_vault` not push and let callers own the event.

### F12 — Low — Shoot presentation/input leaks outside the shootout

- `camera_on_foot` plays the Shoot pose whenever `input.shoot &&
  can_fire()` (`mission.rs:977-979`) in *every* on-foot stage, although no
  shot can fire outside StreetShootout — the player mimes shooting in e.g.
  CollectCash with no ammo/sound/FX.
- In BlowVault, `input.shoot` also detonates the C4 (`mission.rs:771-775`)
  while the prompt only advertises `[F]` (`mission.rs:765-769`); this does
  not consume ammo or feed `try_fire`, and feeds F4 if held.

Recommended fix: gate the Shoot pose to StreetShootout, and either add the
shoot binding to the detonate prompt or remove shoot as a detonate input.

### F13 — Info — Zero-cop levels make the shootout silently skippable (no panic)

- `spawn_police` sets `cops_required = 6.min(len)` (`mission.rs:1334`); with
  no cop markers `cleared = cops_killed >= cops_required` is immediately
  true (`mission.rs:852`) and the truck can be entered without firing. This
  is graceful degradation, verified panic-free (empty `targets` in
  `hitscan` is a clean miss), but a content error would be invisible.

Recommended fix (optional): log a warning when `spawn_cops` returns empty in
StreetShootout/PoliceArrival context.

---

## Verified-correct checklist

- **Trigger fed every frame incl. release (shootout):** `update_shootout`
  calls `try_player_shot(input.aim, input.shoot, ...)` unconditionally
  every frame (`mission.rs:843`); `Weapon::try_fire` latches edges
  (`weapons.rs:498-499`), Auto clears queued press on release
  (`weapons.rs:510-513`), semi hold does not refire (weapon test
  `weapons.rs:1160`). Caveat: F4 outside the shootout, F7 semi buffer.
- **Reload gating:** `can_fire` requires `reload_left <= 0`
  (`weapons.rs:421-425`); manual reload is fed after the shot attempt in
  the same frame (`mission.rs:844-846`) and empty-mag auto-reload engages
  (`weapons.rs:483-484, 522-525`); mission test `reloading_blocks_player_fire`
  passes. Reload key order (shot attempt first) is benign.
- **No double damage / nearest only / wall blocking:** `hitscan` →
  `nearest_hit` caps actor tests at the world-hit distance and keeps only
  the strict nearest (`weapons.rs:694, 703-714`, wall wins ties, terrain
  included via `raycast_level`); the mission applies damage exactly once
  (`mission.rs:1245`) and never calls `record_hit`, so the hit event pushed
  at `:1254` is the only one. Dead actors are skipped via the alive flag in
  the target snapshot (`mission.rs:1237-1241`, `weapons.rs:704-712`).
  Tests: `player_shot_hits_the_nearest_actor_once`,
  `wall_blocks_the_actor_behind_it` pass.
- **Death bookkeeping:** `Actor::damage` returns `true` only on the
  alive→dead transition (`actors.rs:143-158`), so `cops_killed` increments
  once per cop on both paths — player (`mission.rs:1247-1249`, with
  `shots_hit` at `:1246` for any actor hit) and companions
  (`mission.rs:1163-1168`, dead-skip at `:1152` also neutralizes the stale
  companion snapshot taken at `:1112-1116`).
- **Event mapping:** MuzzleFlash + `Sound::Rifle` (`mission.rs:1274-1277`),
  Impact (`:1278-1280`), Blood + headshot `Shake(0.08)` (`:1287-1290`);
  dry/reload drained silently (`:1294-1296`). Queue is emptied via
  `take_events` (`weapons.rs:587-589`); per-shootout-frame queue depth is
  ≤3, far under the 32 cap (`weapons.rs:377`), so no overflow loss in the
  normal loop (see F9 for outside-shootout staleness). Ordering within a
  shot is muzzle → kill `Sound::Impact` → blood/impact/shake, applied in
  vec order by `app.rs:690-712` after `update` + `tick_script`
  (`app.rs:371-377`); the beat only runs in PoliceArrival, where no shots
  occur, so there is no ordering clash with wanted shakes.
- **Spread determinism:** fixed-seed `Rng` (`mission.rs:288`),
  `spread_dir` uniform-disc sample consumes exactly two draws and only on
  an actual shot (`mission.rs:1235`, `weapons.rs:866-881`); bloom sampled
  pre-shot matches `consume_shot` (see F10 for the duplication caveat).
  Note the RNG is not reseeded on checkpoint restart, so retry attempts are
  not shot-for-shot reproducible — deterministic within a run, which is
  what the smoke harness relies on.
- **Recoil once per frame:** single call site after stage dispatch
  (`mission.rs:575`), delta/telescoping application (`:1305-1319`), and
  suppression-with-tracking for vehicle/cutscene (`:1308-1313`) is correct
  in normal play; exceptions are F1 (restart) and F6 (pitch clamp).
  `weapon.tick` is called once per `update` (`:553`) and the app uses fixed
  `dt` (`app.rs:318`), so no multi-shot catch-up bursts occur in production.
- **Stage gating (player):** the only `try_player_shot` caller is
  `update_shootout`; BlowVault shoot does not consume ammo (F12). Wanted is
  untouched by shooting: beat escalation (`mission.rs:624-627`), checkpoint
  save/restore (`:428, :481`), fail clears wanted and drops the beat
  (`:509-517`); PoliceArrival restarts re-arm the beat correctly.
- **Panics:** empty cops (clean miss, F13), dead cops (skipped, and
  `Cop::damage` is a no-op returning `false` when dead,
  `actors.rs:647-654`), zero ammo (`can_fire` guards the decrement,
  `weapons.rs:424, 469`; empty+reserve reloads, empty+no-reserve dry-fires
  once per hold), missing weapon (infallible value field; `accuracy()`
  guards div-by-zero at `weapons.rs:610-614`). `cops[idx]`
  (`mission.rs:1245`) is index-safe because `targets` is built from the
  same vec in the same call with no intervening mutation.
