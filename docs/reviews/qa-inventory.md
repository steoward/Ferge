# Adversarial QA — weapon inventory (`c52e163`)

Scope reviewed:

- `prologue/src/weapons.rs` as merged in `c52e163` (752 insertions, 0 deletions
  in this file; unchanged since, line numbers below are current HEAD) plus the
  one mission arm in `prologue/src/mission.rs:1294-1297`.
- Pre-merge API surface via `git show c52e163^:prologue/src/weapons.rs`.
- Live caller context in `prologue/src/mission.rs` (single-`Weapon` field,
  checkpoint save/restore, tick order, event drain).
- No source files were modified. The only file written is this report.

## Method

- Baseline: `cargo test -p ferge-prologue --lib` — **378 passed, 0 failed**.
  All findings are therefore behaviour/coverage gaps in paths the shipped
  tests do not exercise, not shipped-test failures.
- Line-by-line inspection of the new inventory code
  (`weapons.rs:676-1065`, `Weapon::cancel_reload`/`add_reserve` at
  `:476-491`, Shotgun spec at `:70-83`) and the pre-existing trigger/fire
  state machine it reuses (`:493-594`, `:657-665`).
- Targeted traces for each hunt item (slot cycling, cooldown/`dt`,
  reload-cancel, per-weapon isolation, pickup radius/respawn, saturation,
  event ordering/overflow, Shotgun slot, API breakage), with exact step
  sequences where a defect is claimed.
- One f32-exact Python simulation for the float-sensitive claim (switch
  cooldown epsilon, F8); the rest is deterministic code-path analysis —
  the state in question (`queued_press`, `trigger_latch`, `fire_accum`,
  `respawn_left`) has no other writers than the lines cited.
- No probe/test files were created in the repo.

Severity: **High** = unintended discharge / wrong-grant reachable in normal
play; **Medium** = wrong results on edge or caller-contract-dependent inputs,
or a shipped feature not reachable; **Low** = robustness, latent/dead paths,
misleading docs/API semantics.

**Headline:** the nominal paths are solid — empty-slot cycling wraps
correctly, hostile non-finite/negative `dt` is sanitized everywhere, ammo
saturates correctly, per-weapon magazine/bloom/recoil are genuinely separate
`Weapon` instances, and no pre-existing in-repo signature changed. The
defects concentrate where the new inventory meets the old per-weapon trigger
state: buffered presses and trigger latches are **not reset on
reload-cancel/switch** (ghost discharge, F1), holstered weapons accumulate
unbounded fire debt (F2), pickups are consumed for zero granted ammo (F3),
take weapons through floors (F4), and the whole feature is not yet wired
into the mission (F9).

---

## Findings

### F1 — High — Buffered press and trigger latch survive reload-cancel/switch: weapon discharges with no trigger input

- Where: `prologue/src/weapons.rs:476-482` (`cancel_reload`),
  `:555-594` (`try_fire`), `:838-860` (`switch_to_inner`); no reset anywhere
  (`queued_press`/`trigger_latch` at `:399-403` have no switch/holster reset
  path — grep confirms the only writers are `try_fire` and constructors).
- Evidence (deterministic trace):
  1. Pistol is reloading (or on fire-cooldown). Player taps trigger:
     `try_fire(true)` sets `queued_press = true` (`:558-560`); the shot fails
     (reloading), and the buffered press "survives until it can fire"
     (`:592-593`). Player releases: for Semi, `wants = self.queued_press`
     (`:564-565`) ignores the released trigger, so the press stays buffered
     indefinitely — there is no expiry (contrast Auto, which clears it on
     release at `:568-571`).
  2. Player switches with `switch_to_cancelling_reload` (`:854-857`): reload
     cancelled, slot changes, but neither weapon's `queued_press`/
     `trigger_latch` is touched. `Inventory::tick` (`:897-899`) ticks the
     holstered pistol but never calls `try_fire`, so the buffered press
     persists for the entire holster.
  3. Player switches back seconds later and the mission polls
     `try_fire(aiming, false)` (trigger up): `pressed = false`, but Semi
     `wants = queued_press = true`, `consume_shot` succeeds → **the pistol
     fires with the trigger released**, spending a round and kicking recoil.
  - Same root cause, two sibling symptoms: (a) switching to a Semi weapon
    while *holding* the trigger counts as a fresh press (incoming
    `trigger_latch` is `false`), so a held trigger refires Semi after every
    switch; (b) a press+release performed entirely while a weapon is
    holstered is swallowed on re-equip when the stale latch is still `true`
    (edge detection at `:556` never sees it).
  - The ghost shot also occurs without switching (press during a 2.6 s
    shotgun reload, release, reload finishes → next `try_fire(false)`
    fires) — the inventory commit amplifies a pre-existing no-expiry buffer
    into a cross-weapon leak with unbounded lifetime.
- Fix: reset trigger state on every successful switch — clear `queued_press`
  (and resync `trigger_latch`) on both outgoing and incoming weapons in
  `switch_to_inner` (`:854-859`); clear `queued_press` in `cancel_reload`;
  add a short buffer expiry (e.g. 150 ms timestamp) to `try_fire` so a press
  cannot outlive its reload. The latch resync needs the current held state:
  either accept it in a `sync_trigger(held)` call the mission makes after a
  switch, or clear latch+queue and require a release+press (simpler, safe).
  Regression tests: press-during-reload → cancel-switch → switch back →
  `try_fire(false)` must not fire; hold-through-switch must not refire Semi;
  press-during-holster must not be swallowed-or-fired spuriously after
  re-equip sync.

### F2 — Medium — Holstered weapon accumulates unbounded fire debt when its trigger latch is stale-true; burst on re-equip

- Where: `prologue/src/weapons.rs:502-504` (accumulator cap only when
  `!trigger_latch`), `:897-899` (`Inventory::tick` ticks every holstered
  weapon, but nothing clears a holstered weapon's latch).
- Evidence: fire carbine Auto while holding trigger (`trigger_latch = true`
  on the carbine), switch away still holding. The player releases the mouse
  while the pistol is equipped, but the holstered carbine's latch stays
  `true` forever — `Inventory::tick` keeps adding `dt` to its `fire_accum`
  with no cap (`:498`, cap skipped at `:502`). After 10 s holstered the
  carbine banks ≈10 s ≈ 103 intervals. Switch back with trigger held:
  Auto `wants = trigger`, one round per `try_fire` call per frame until the
  debt is spent — the magazine empties at frame rate (30 rounds in 0.5 s
  instead of 2.9 s at 620 RPM), bypassing the fire-rate gate the accumulator
  exists to enforce.
- Fix: in `Inventory::tick`, cap holstered weapons' accumulators regardless
  of latch (same module, so `weapon.fire_accum = weapon.fire_accum.min(weapon.fire_interval())`
  for non-current slots is one line), or give `Weapon` a `holster_tick(dt)`
  that decays bloom/recoil/reload and clears latch/queue. Covered by F1's
  switch-reset if latch resync is done, but the cap is cheap defense in
  depth. Regression test: latch-true holster for N seconds, re-equip, assert
  at most one banked shot.

### F3 — Medium — Pickup is consumed and starts respawn when it grants zero ammo; `Pickup` event contract is then false

- Where: `prologue/src/weapons.rs:1042-1061` (`try_collect`), contract at
  `:338-344`, saturation arithmetic at `:487-491` (itself correct).
- Evidence: when the kind is already carried, `try_collect` calls
  `give_ammo(kind, self.ammo)` and unconditionally follows the success path:
  builds `Pickup { ammo: granted }`, sets `respawn_left` (`:1057-1061`).
  If reserve is already `u32::MAX` (or the pickup's `ammo == 0`), `granted`
  is 0 (`add_reserve` saturating): the player gets nothing, the pickup still
  disappears for `respawn_time` (default 20 s), and the emitted event
  (`ammo: 0`) is indistinguishable from a weapon grant — directly
  contradicting the documented contract "`slot` received the weapon itself
  when `ammo` is zero" (`:338-340`). A consumer cannot tell "new weapon"
  from "wasted pickup" from the event alone.
- Fix: if already carrying and `granted == 0` (and `self.ammo > 0`), do not
  consume: return `None`, leave the pickup available (early-return before
  setting `respawn_left`). Optionally split the event so a weapon grant and
  an ammo grant are distinguishable even at 0. Regression test: reserve at
  `u32::MAX`, `try_collect` → `None`, pickup still available, no event.

### F4 — Medium — Pickup range ignores Y completely: collect through floors and across slope height differences

- Where: `prologue/src/weapons.rs:1015-1021` (`in_range` uses
  `dist_xz` only), `prologue/src/collision.rs:1225-1227` (`dist_xz` drops
  Y by construction). The shipped test encodes the behaviour as intended:
  `weapons.rs:2240` asserts a player 50 m above (`y = 50`) collects.
- Evidence: a pickup on a ground floor is collectible from the floor/roof
  directly above it within XZ radius; on a slope, a player 1.45 m away in XZ
  but ~10 m downhill collects "through the hill". Ground-plane distance is
  a reasonable choice for *horizontal* reach, but with zero vertical
  tolerance there is no floor/stairwell separation at all. Related footgun:
  `in_range` also ignores `is_available` (`:1001-1003`), so a HUD prompt
  built on `in_range` will advertise a respawning pickup that
  `try_collect` (`:1039`) refuses.
- Fix: add a vertical window alongside the XZ radius
  (`(player.y - position.y).abs() <= vertical_tolerance`, e.g. a field
  defaulting to ~2 m, or 3D distance with the XZ radius kept for reach).
  Update the `:2240` test to assert the tolerance boundary instead of
  50 m acceptance. Document that callers wanting a prompt should check
  `is_available() && in_range(..)`, or fold availability into a
  `can_collect` helper.

### F5 — Low — `WeaponPickup` builders accept hostile radius/respawn silently; NaN respawn becomes an infinite ammo farm

- Where: `prologue/src/weapons.rs:985-998` (`with_radius`/`with_respawn`
  store raw), consumed at `:1057-1061`; radius is guarded per-call at
  `:1016-1017` but respawn is not.
- Evidence: `with_respawn(f32::NAN)` (or `INFINITY`, or any negative) →
  `try_collect` maps non-finite to `0.0` and negatives via `.max(0.0)`, so
  `respawn_left = 0` and the pickup is instantly re-collectible — standing
  in the radius grants ammo every frame until saturation (then F3 wastes
  it). Conversely `with_radius(f32::NAN)`/`0.0`/`negative` creates a pickup
  that can never be collected, with no diagnostic. This is inconsistent
  with the rest of the file, which sanitizes `dt`, radius, and positions at
  every entry point.
- Fix: sanitize in the builders (radius: finite and > 0 else
  `DEFAULT_RADIUS`; respawn: finite and ≥ 0 else `DEFAULT_RESPAWN`), and
  change the `:1057-1061` fallback from `0.0` to `DEFAULT_RESPAWN` so a
  directly-assigned pub field (`respawn_time` is pub, `:965`) cannot erase
  the timer either.

### F6 — Low — `give_weapon`'s fallback and full-inventory replacement are unreachable under the kind invariant; replacement would silently drop the equipped weapon

- Where: `prologue/src/weapons.rs:918-933`; replacement `:926-932` promises
  "the pickup slot is replaced (the old weapon is dropped)".
- Evidence: there are exactly 3 `WeaponKind`s and 3 slots. `give_weapon`
  returns `None` early if `has_kind` (`:919-921`). For the replacement
  branch, all 3 slots must be full while the requested kind is absent —
  by pigeonhole the full slots then contain a duplicate kind, which the
  intended API never creates. The same argument makes the
  first-empty-slot fallback (`:926-929`) dead under the invariant (absent
  kind ⇒ its home slot is empty). Both branches are only reachable by
  breaking the invariant through the pub escape hatches: `Weapon.kind` is
  pub (`:384`) and `slot_mut` returns `&mut Weapon` (`:795-797`), so a
  caller can duplicate kinds or park a kind in a foreign slot — after which
  `give_ammo`/`slot_of_kind` silently target only the first match, and the
  replacement branch can drop the *currently equipped* weapon (Pickup is
  current whenever the shotgun is out, F-shotgun below) with no
  `SwitchResult`, no cooldown, and its queued events/ammo silently lost.
- Fix: delete the replacement behaviour — return `None` when the home slot
  is occupied and no empty slot exists (or assert the unique-kind
  invariant in debug). If replacement is ever wanted, it must refuse to
  replace the current slot or go through switch semantics. Fix the doc
  comment to match whichever behaviour remains. Note the unreachable
  branch currently has no test coverage (it cannot be covered via the
  intended API — itself a smell).

### F7 — Low — Event stream: pickup event is queued on the wrong weapon, cross-weapon drain is slot-ordered (not chronological), and inventory exposes no drop count

- Where: `prologue/src/weapons.rs:1062` (`inventory.current_mut().push_event(event)`),
  `:936-942` (`Inventory::take_events`), per-weapon queue `:657-665`
  (drop-oldest, correct in isolation; test `:1921-1946`).
- Evidence:
  1. `try_collect` queues `Pickup` on the *currently equipped* weapon, not
     the weapon/slot that received it (`event.slot`). Typical case — shotgun
     picked up while pistol is out — puts the event on the pistol queue.
     It is only visible to a consumer draining `Inventory::take_events`;
     a consumer draining the pickup slot's weapon (a natural reading of
     `event.slot`) never sees it. It also consumes a slot in the current
     weapon's 32-event queue, potentially evicting its oldest combat event.
  2. `take_events` concatenates per-slot queues in slot order. If events
     from two weapons are undrained across a switch (carbine fires, switch,
     pistol fires, then drain), the pistol's `MuzzleFlash` is delivered
     before the carbine's earlier one — chronology is lost. Per-frame
     draining hides this; any less frequent consumer (e.g. the mission's
     shootout-only drain, F9) hits it.
  3. `events_dropped` exists per weapon (`:640-642`) but there is no
     inventory-level aggregate, and `take_events` clears queues without
     surfacing loss — overflow of a holstered weapon's queue (e.g. its
     `ReloadFinished` at `:517`) is invisible unless the caller polls every
     slot before draining.
- Fix: queue the pickup event on the receiving weapon; add a monotonic
  sequence (or timestamp) if cross-weapon chronology matters to consumers,
  else document slot order explicitly; add `Inventory::events_dropped()`
  summing the slots. At minimum, document (1) so consumers know to drain
  the aggregate. Tests: pickup while non-pickup weapon equipped →
  event found via the receiving slot's queue; cross-switch drain order
  asserted.

### F8 — Low — Switch semantics bundle: cancel-variant silently doesn't cancel on blocked paths, cooldown gate is partition-sensitive, firing is not gated by the cooldown, huge finite `dt` discontinuity

- Where: `prologue/src/weapons.rs:838-860` (gate order), `:747`
  (`SWITCH_COOLDOWN`), `:817-819` (`can_switch`), `:894-896` (`tick`).
- Evidence:
  1. `switch_to_cancelling_reload` only cancels after *all* gates pass
     (`:854` is after Empty `:840`, AlreadyCurrent `:843`, and CoolingDown
     `:849-853` early returns). During cooldown it returns `CoolingDown`
     and the reload keeps running — atomic, arguably correct, but the name
     and doc (`:832-833` "instead of refusing the switch") promise a
     cancel that does not happen on those paths. Gate precedence
     (Empty > AlreadyCurrent > Reloading > CoolingDown) is undocumented;
     `switch_to` returns `Reloading` even when also cooling down.
  2. No epsilon on the cooldown gate (`> 0.0` at `:849`, unlike
     `can_fire`'s `- 1e-6` at `:459`). f32 simulation of `Inventory::tick`:
     three ticks of `dt = 0.1` from 0.30 leave `1.49e-08 > 0` — a fourth
     tick is needed, while one tick of `0.3` frees the switch. The codebase
     otherwise treats partition-independence as a correctness property
     (recoil, fire debt); here the effective lockout depends on how `dt`
     is partitioned (at exactly 1/60 per frame it happens to land on 0.0).
  3. The cooldown locks out *further switches* only (doc `:746`); the newly
     equipped weapon can fire the same frame via `current_mut().try_fire`
     — draw-time is zero. If that is intended, fine; it is currently
     undocumented as a policy and untested.
  4. `dt` sanitization is discontinuous: `NaN`/`±∞`/negative freeze the
     cooldown (`:895`), but a finite `f32::MAX` instantly clears the
     cooldown, finishes every holstered reload, and respawns every pickup
     (the same holds for `Weapon::tick` reload/bloom and
     `WeaponPickup::tick` `:1026`; only `Recoil::tick` clamps to 0.25 s).
     The test name `inventory_and_pickup_ignore_hostile_dt` (`:2276`)
     overclaims for finite-huge values.
- Fix: document gate precedence and that cancel happens only on success;
  treat `remaining <= 1e-6` as elapsed (mirror `:459`); decide and document
  the draw-fire policy (gate `try_fire` during cooldown or state instant
  draw); clamp/sanitize huge finite `dt` consistently (e.g. cap tick `dt`
  at some max frame) or document that finite-huge is treated as real
  elapsed time. (Latent nit, no fix needed: `can_switch` uses `<= 0.0`
  (`:818`) while `switch_to_inner` uses `> 0.0` (`:849`) — they disagree
  only for NaN, which cannot occur: the cooldown is private, set to
  `0.0`/`0.30`, and `tick`'s `.max(0.0)` heals NaN.)

### F9 — Medium — Feature is not wired into the game: mission still runs a single `Weapon`, checkpoint would lose the inventory, pickup event is discarded

- Where: `prologue/src/mission.rs:157` (`pub weapon: Weapon`), `:254`,
  `:458-460`; event drain `:843`, `:1259-1263`, discard `:1294-1297`.
- Evidence: `Inventory`/`WeaponPickup` are referenced nowhere outside
  `weapons.rs` (grep: only tests). The mission ticks one weapon
  (`mission.rs:553`), fires/drains only it, and only during StreetShootout
  (`:843` → `drain_weapon_events` `:1260` takes the single weapon's queue).
  Checkpoint save stores only `magazine`/`reserve` (`:420-421`) and restore
  constructs a fresh Rifle (`:458-460`): naively swapping in an `Inventory`
  later would silently drop the pistol/shotgun, the current slot, and all
  per-weapon state on every checkpoint restart. The one merged mission
  change adds `Pickup { .. }` to the silent-discard arm (`:1297`), so even
  once wired a pickup produces no sound/HUD feedback and no auto-equip;
  holstered `ReloadFinished` events would strand in holstered queues until
  a shot-frame drain (compounding F7).
- Fix (wiring checklist): replace `Mission.weapon` with `Inventory`
  (tick it every frame at `:553`'s site, drain `Inventory::take_events`
  every frame regardless of stage/firing, route switch input through
  `switch_to*` results); extend `Checkpoint` with per-slot
  kind/magazine/reserve + current slot; give `Pickup` real FX/HUD handling;
  spawn, tick, and `try_collect` pickups in the loop. Until then this
  commit is library-only — correct as a stepping stone, but the merged
  player-visible behaviour is unchanged.

### F10 — Low — Reload-cancel has no event, discards all progress, and is publicly usable to skip reload without switching

- Where: `prologue/src/weapons.rs:476-482`, event enum `:336-337`
  (`ReloadStarted`/`ReloadFinished` only).
- Evidence: `cancel_reload` sets `reload_left = 0` with no event, so an
  event-driven reload UI sees `Started` with neither `Finished` nor a
  cancel signal (polling `is_reloading()` works; the doc does not say
  polling is the contract). Re-beginning after a cancel restarts the full
  `reload_time` — "loads nothing" is documented (`:474-475`) but total
  progress loss is not stated. Separately, `cancel_reload` is pub on
  `Weapon`, so any caller can begin → cancel → fire the partial magazine
  with zero elapsed reload time and no switch — the reload becomes
  cosmetic unless callers are disciplined (the inventory path is the
  intended user).
- Fix: add a `ReloadCancelled` variant (and handle it in the mission arm
  instead of the discard bucket), document progress loss explicitly, and
  either crate-restrict `cancel_reload` to the inventory switch path or
  document that direct callers bypass reload timing by design. (The
  `queued_press` half of cancel semantics is F1.)

### F11 — Low — API breakage is downstream-only, but real: two enum additions break exhaustive matches for external consumers

- Where: `prologue/src/weapons.rs:27` (`WeaponKind::Shotgun`),
  `:340-344` (`WeaponEvent::Pickup`); only in-repo exhaustive consumer is
  `mission.rs:1273-1299`, fixed in this commit.
- Evidence: `git diff c52e163^ c52e163` for `weapons.rs` is 752 insertions,
  0 deletions — every pre-existing signature, field, spec value (Pistol/
  Rifle), and behaviour is textually unchanged, and the full in-repo suite
  passes (378). Within this repo the pre-existing `Weapon` API is intact.
  But in Rust, adding variants to pub non-`#[non_exhaustive]` enums is a
  breaking change for any downstream exhaustive `match` on `WeaponKind`/
  `WeaponEvent` (the mission arm is proof: it had to change to compile).
- Fix: accept and note it as a breaking change for downstream consumers
  (this is a `publish = false` game crate, so impact is internal), or
  annotate future-facing enums `#[non_exhaustive]` before external use.
  No code change required for this repo.

---

## Verified OK (hunt items with no defect found)

- **Slot cycling with empty slots** — `cycle` (`:873-887`) walks
  `rem_euclid` indices, skips empty slots, wraps both directions, and
  returns `AlreadyCurrent` for a single-weapon inventory after a full loop;
  blocked cycles correctly surface `Reloading`/`CoolingDown` from
  `switch_to` instead of skipping to the next slot. Covered by
  `cycling_follows_the_fixed_slot_order` (`:2101-2178`: wrap both ways,
  empty-skip, single-weapon, determinism). Residual: predicates are
  correct under the never-empty invariant (next bullet).
- **Current-slot-never-empty invariant** — `slots`/`current` are private
  (`:740-742`); both constructors (`:750-771`) seed the current slot;
  there is no remove API and `slot_mut` yields `&mut Weapon`, not
  `&mut Option<Weapon>`, so the `expect` in `current()` (`:773-785`)
  is unreachable via the intended API. `give_weapon` replacement (F6)
  also always leaves `Some` behind.
- **Switch cooldown / reload `dt` NaN handling** — `Inventory::tick`
  (`:895-896`), `Weapon::tick` (`:496`), `WeaponPickup::tick` (`:1025`),
  and `Recoil::tick` all map non-finite/negative `dt` to 0; cooldown,
  bloom, recoil, reload, and respawn timers freeze rather than jump or
  poison. Covered by `inventory_and_pickup_ignore_hostile_dt` (`:2276`)
  and the pre-existing `recoil_tick_terminates_for_hostile_dt` (`:1664`).
  Residuals are F8(2)/(4) only.
- **Reload-cancel atomicity (success path) and ammo semantics** — cancel
  is applied only after Empty/AlreadyCurrent/Reloading/CoolingDown gates
  pass (`:838-857`), a refused switch starts no cooldown and loads
  nothing; test `cannot_switch_while_reloading_unless_cancelled`
  (`:2075-2099`) covers refusal, cooldown untouched, and magazine
  preserved. (Blocked-path cancel semantics: F8(1); missing event: F10.)
- **Per-weapon state isolation (nominal)** — each slot owns a full
  `Weapon` (`:740`); magazine/reserve tests (`:2006-2044`) and
  bloom/recoil/fire-rate test (`:2251-2273`) confirm isolation, including
  the documented choice that holstered bloom/recoil decay and holstered
  reloads finish (`Inventory::tick` `:897-899`, doc `:891-893`). The leaks
  are specifically trigger/fire-accumulator state (F1/F2), not
  ammo/bloom/recoil.
- **Give-ammo saturation arithmetic** — `add_reserve` (`:487-491`) uses
  `saturating_add` and returns the accepted delta; `give_ammo`
  (`:906-910`) targets only the matching kind. Covered by
  `give_ammo_saturates_and_requires_the_weapon` (`:2295-2304`). The defect
  is in pickup *consumption* at saturation (F3), not the arithmetic.
- **Pickup happy path + respawn timer** — out-of-range refusal, weapon
  grant with `ammo: 0`, re-collect refusal while respawning, timer expiry
  via `tick`, then ammo grant (`:2181-2235`) all behave as documented for
  sane builder values. Edges are F3/F4/F5.
- **Shotgun default slot (placement)** — `WeaponKind::Shotgun →
  WeaponSlot::Pickup` (`:32-37`); `with_only(Shotgun)` correctly equips
  index 2 (`:762-771`); normal give flow lands it in Pickup and cycling
  order Pistol → Carbine → Pickup is consistent both directions. Design
  notes, not defects: the shotgun is a single-ray slug via `hitscan`
  (one pellet, damage 55, spec `:70-83`) rather than a pellet spread,
  and Pickup doubles as `give_weapon`'s sacrificial slot (F6, currently
  dead code).
- **Per-weapon event overflow policy** — bounded 32, drop-oldest,
  `events_dropped` counter (`:657-665`, `:640-642`), newest kept; test
  `:1921-1946` verifies eviction order and count. Inventory-level
  routing/aggregation gaps are F7.
- **Pre-existing `Weapon` API (in-repo)** — zero deletions in
  `weapons.rs`; Pistol/Rifle specs, `fire`/`hitscan`/`consume_shot`/
  `try_fire` signatures and legacy no-falloff `fire()` contract unchanged
  (downstream exhaustive-match break only, F11). `cargo test -p
  ferge-prologue --lib`: 378 passed.

## Suggested regression tests (one per finding)

1. F1: press during reload → `switch_to_cancelling_reload` → switch back →
   `try_fire(false)` is `None` and magazine unchanged; hold-through-switch
   does not refire Semi.
2. F2: holster an Auto weapon with latch true for 5 s of ticks; re-equip and
   hold — shots in the first 0.5 s ≤ RPM bound.
3. F3: reserve = `u32::MAX`; `try_collect` returns `None`, pickup available.
4. F4: pickup at y=0, player at y=3 (above tolerance) → `in_range` false;
   `!is_available` pickup → not collectible-advertised.
5. F5: `with_respawn(NaN)` → respawn uses default, second collect blocked
   until ticked; `with_radius(NaN)` collects at default radius.
6. F6: full inventory + `give_weapon` → `None` and current weapon unchanged
   (once replacement is removed); assert under intended API only.
7. F7: pickup while Carbine equipped → event drainable from Pickup slot;
   overflow a holstered weapon → inventory drop count increases.
8. F8: cooldown freed by 3×0.1 ticks (epsilon); cancelling-switch during
   cooldown leaves reload running (documented) — assert whichever policy
   is chosen.
9. F9: mission-level test once wired — switch weapons, checkpoint,
   restart, assert slots/current/ammo restored; holstered `ReloadFinished`
   delivered by aggregate drain without firing.
10. F10: cancel reload → `ReloadCancelled` (or documented polling) observed;
    re-begin reload takes full time.
