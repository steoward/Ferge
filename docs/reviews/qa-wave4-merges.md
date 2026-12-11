# QA wave-4 merges — review of `9f6af84..85babc0` (HEAD `85babc0`)

Read-only review of every source commit in the range, via `git show <hash>`
plus current-tree line inspection. No source, test or config files modified;
this report is the only file written.

Commits in range (all four have source changes; none skipped as docs-only):

| Hash | Subject | Main files |
|---|---|---|
| `9f982ad` | fix(gameplay-vm): retain waits across handoff, exact comparisons and snapshot validation | `crates/gameplay/src/script.rs` |
| `36f5576` | fix(input): one-shot tap release so a real modifier release is immediate | `crates/input/src/device.rs`, `crates/input/src/input_system.rs` |
| `4e12fd2` | feat(opencode): ferge-routing guard for misplaced tool-call markup | `.opencode/plugins/ferge-routing/index.js` (+ tests, dispatch docs) |
| `85babc0` | fix(prologue-vehicles): wreck state, siren colour, closed wheel mesh and bounded handling reads | `prologue/src/vehicles.rs`, `prologue/src/handling.rs` |

## Counts by severity

| Severity | Count |
|---|---|
| Critical | 0 |
| High | 0 |
| Medium | 4 |
| Low | 8 |
| **Total findings** | **12** |

All targeted test runs passed (see Verification). No external failures.

## Top 3 findings

1. **VM-W1 (Medium)** — `restore_snapshot` into a VM that is already inside a
   live `ScriptFiber` silently loses the restored wait: the fiber's
   private `wait_condition` is never resynced, so the next fiber tick
   overwrites/clears the restored `active_wait`.
2. **VEH-1 (Medium)** — the destroyed-car branch of `Car::drive` returns
   before the yaw sync and kerb bounds the normal branch performs, so a
   sliding wreck's mesh/camera heading is frozen and it can leave the road.
3. **VM-W2 (Medium)** — the retained-wait fix is honoured by `ScriptVm::tick`
   but bypassed by the equally public nonzero `run()`/`run_with_budget()`:
   `execute` unconditionally clears `active_wait`/`pending_wait`, so a host
   driving the VM with `run()` resumes straight past a `WaitSeconds`/
   `WaitUntilCondition`.

---

## Script VM wait-retention deep dive (`9f982ad`)

### Normal manager/fiber path: no lost or double-decremented wait (verified)

Traced every entry path in `crates/gameplay/src/script.rs`:

- **Fresh wait through a fiber.** `execute` sets `active_wait` and
  `pending_wait` (`:1616-1619`, `:1643-1647`, `:1661-1664`); `ScriptVm::tick`
  takes `pending_wait` and returns the yield without subtracting dt
  (`:1478-1482`); `ScriptFiber::tick` stores it as its condition
  (`:188-196`). Later ticks decrement only the fiber copy and mirror the
  remainder into the VM via `set_active_wait` (`:147-154`, `:155-164`,
  `:201-204`); `vm.tick` is not called while not ready, so exactly one
  decrement per manager update. `Frames` and `Seconds` are symmetric.
  When the fiber timer elapses it clears `active_wait` and calls `vm.tick`
  once (`:169-182`), which runs with no active wait — no second subtraction
  of the same dt.
- **Bare `vm.tick` (no fiber).** `pending_wait` is handed out once
  (`:1444-1447`); subsequent ticks re-check `active_wait`, decrementing
  once per call (`:1448-1476`). `double_tick_does_not_resume_past_a_false_wait_until`
  and the snapshot tests cover this and pass.
- **Restored into a fresh fiber.** Snapshot `active_wait` is restored
  (`:1914`), fiber condition is `None`, so the first tick takes the VM's
  re-check path and subtracts that frame's dt exactly once
  (`snapshot_after_fiber_handoff_keeps_the_pending_wait` passes).
- **`Predicate`/`Until`.** The not-ready branch sets no `remaining`
  (`:166`), so `active_wait = Until(key)` is retained unchanged for
  snapshots; on predicate-true the fiber clears it and resumes. Correct.
- **Budget pause.** `execute` clears the wait only when execution actually
  resumes (`:1515-1518`); budget exhaustion yields `ScriptYield::Yield`
  and the fiber condition becomes `None` (`:185-187`), next tick re-runs.

So the headline VM2-01 handoff is sound **on the manager path** (which is
what the prologue police beat uses, `prologue/src/mission.rs:695,723-726`).
The losses below are on the other public entry paths into the same state.

### VM-W1 (Medium) — restore into a live fiber loses the restored wait

- **Where:** `crates/gameplay/src/script.rs:138-205` (`ScriptFiber::tick`),
  `:1903-1916` (`restore_snapshot`); exposed via `ScriptManager::vm_mut`
  (`:288`, used by the commit's own tests).
- **Evidence:** `restore_snapshot` replaces `pc/stack/locals/status/active_wait`
  on the VM but cannot touch the owning fiber's private `wait_condition`.
  Concrete sequence: spawn a `WaitSeconds(30)` VM in a manager, tick to
  `Seconds(28)` in the fiber, take snapshot S (30 s, taken earlier), then
  `manager.vm_mut(id).restore_snapshot(&S)`. VM now reports 30 s, but the
  fiber still holds `Seconds(28)`. Next tick the fiber decrements its own
  copy and calls `vm.set_active_wait(Seconds(27))` (`:201-204`), overwriting
  the restored 30 — the rollback is gone after one tick. Worse cross-kind
  case: restore a `Waiting(Until("FLAG"))` snapshot over a live
  `Seconds(28)` fiber; when the seconds elapse the fiber clears the VM wait
  (`:174-178`) and resumes **past `WaitUntilCondition` with FLAG never set**
  — a mission gate (cf. `BEAT_ARMED_GLOBAL`, `mission.rs:692-694`) is skipped.
  The commit's tests only restore into a just-spawned fiber whose condition
  is still `None`, so they do not catch this.
- **Fix:** add a fiber/manager-level restore (e.g.
  `ScriptFiber::restore_vm_snapshot` / `ScriptManager::restore_vm_snapshot`)
  that, after `vm.restore_snapshot`, derives `wait_condition` from
  `snapshot.wait` (`Frames→Frames`, `Seconds→Seconds(sanitize_seconds(s))`,
  `Until(k)→Predicate(|ctx| ctx.get_global(k) != 0)`, none/`Finished→None`)
  and sets `is_finished` for finished snapshots. Document that bare
  `vm_mut().restore_snapshot` on a fibered VM is not wait-safe until then.

### VM-W2 (Medium) — nonzero `run()`/`run_with_budget()` discards a retained wait

- **Where:** `crates/gameplay/src/script.rs:1510-1518` (`execute` clears
  `pending_wait`/`active_wait` unconditionally), vs `:1448-1476` (`tick`
  re-checks). `run_with_budget(0)` was correctly made a no-op (`:1410-1414`),
  but any nonzero budget takes the clearing path.
- **Evidence:** `vm.run(ctx)` on a `WaitSeconds(30); PushInt; Return`
  program returns `Waiting` with the wait retained. A second `vm.run(ctx)`
  (the natural “run one frame” host loop) clears it at `:1516-1518` and
  executes `PushInt`/`Return` immediately — the 30 s wait (or a false
  `WaitUntil`) is skipped, while `vm.tick` in the same situation correctly
  re-checks. The two public “advance” APIs now have opposite wait semantics,
  undocumented on `run` (`:1389-1393`).
- **Fix:** in `execute`/`run_with_budget`, if `status == Waiting &&
  (active_wait.is_some() || pending_wait.is_some())` and nonzero budget,
  return `Ok(VmStatus::Waiting)` without clearing (let `tick` be the only
  resumer), or route `run` through the same elapsed-check as `tick`.
  Alternatively document `run` explicitly as force-resume — but then the
  `Waiting` return value is a trap. Also unify the `pending_wait` handoff
  (`:1444-1447` returns the full wait ignoring this tick's dt, whereas a
  restored wait through the same tick subtracts dt): run the same
  elapsed check for a taken `pending_wait` so entry path does not change
  wait length by a frame.

### VM-W3 (Low) — snapshot validation accepts impossible waits; saturated counter is unrestorable

- **Where:** `crates/gameplay/src/script.rs:1920-2073` (no wait-payload
  validation), `:1948-1952` (rejects `u64::MAX`), `:1530` (counter saturates).
- **Evidence:** a hand-crafted/corrupt `Waiting` snapshot with
  `Seconds(NaN)` passes validation, then `tick` computes `NaN > 0.0 == false`
  (`:1458-1462`) and resumes immediately — wait silently dropped.
  `Seconds(f32::INFINITY)` passes, `vm.tick` returns `WaitSeconds(inf)`
  (`:1459-1461`), the fiber sanitizes it to `Seconds(0.0)` (`:192`) and
  resumes next tick — an infinite wait collapses. `Frames(0)` likewise
  resumes instantly. Separately, the live counter saturates to `u64::MAX`
  (`:1530`), and `snapshot()` of such a VM is then rejected by its own
  `restore_snapshot` (`:1948-1952`) — a self-produced snapshot that cannot
  be restored (the test at `saturated_instruction_counter_snapshot_is_rejected`
  enshrines the rejection; practically unreachable, but the invariant
  “snapshot ⇒ restorable” is broken).
- **Fix:** in `validate_snapshot`, reject `Seconds` that is non-finite or
  negative (allow `0.0` — `WaitSeconds(0)` is producible) and `Frames(0)`;
  allow `instructions_executed == u64::MAX` on restore (counter saturates
  harmlessly on the next increment).

### Verified correct / intentional in `9f982ad` (not counted)

- `cmp_int_float` (`:2118-2148`) is exact: fractional-negative, `±0.0`,
  infinities and the 2^53 / `i64::MAX` vs `2^63` boundaries are handled
  (`mixed_int_float_comparison_is_exact_beyond_2_pow_53` passes). Note only:
  the comment “every finite f32 is integral in i128” (`:2130`) is imprecise
  for `|f| > i128::MAX`, where the `as` cast saturates — harmless here
  because saturation still orders correctly against every `i64`.
- Intentional breaking hardening, with repo programs unaffected (no
  `Instruction::Call` in the police-beat program, `mission.rs:1599-1644`):
  not-taken `JumpIfFalse` targets now fault (`:1589-1605`, VM2-09);
  `argc > locals` now faults instead of expanding the frame (`:1696-1701`,
  VM2-05 — legacy expanded frames up to 255 remain restorable, `:1972-1974`);
  `call_native` reserves the return slot before side effects (`:1846-1851`,
  may reject a void native on a full stack — documented tradeoff).

---

## Input tap release (`36f5576`)

Core logic verified sound: `Keyboard::update_with_taps`
(`crates/input/src/device.rs:111-121`) arms `tap_release` only for
`pending_tap && !keys`; because `InputSystem::update` resolves actions
before snapshotting devices (`input_system.rs:391-446`), a tap is honoured
via `pending_tap` on its press frame and via one-shot `tap_release` on the
synthesized release frame, and a genuinely held-then-released modifier has
`tap_release == false` so release is immediate. Both new tests pass
(`released_modifier_does_not_complete_a_chord`,
`held_chord_releases_on_the_modifier_release_frame`), 87/87 crate tests pass.

### IN-1 (Low, pre-existing, widened by this commit) — modifiers ignore binding device scope

- **Where:** `crates/input/src/input_system.rs:523-542` (`modifier_held`/
  `modifiers_match` take no device id), called from `:666`, while the main
  key is device-scoped at `:678` (`device_matches`).
- **Evidence:** a binding scoped with `device_id = Some(2)` for its main key
  can still be completed by a modifier tap/hold on keyboard 1 — including
  the new `tap_release` path. Single-keyboard production setups are
  unaffected.
- **Fix:** pass `binding.device_id` into `modifiers_match` and filter
  keyboards with `device_matches` there, matching the main-key rule.

---

## Prologue vehicles (`85babc0`)

### VEH-1 (Medium) — destroyed branch skips yaw sync and kerb bounds

- **Where:** `prologue/src/vehicles.rs:441-454` (destroyed early return) vs
  `:466-471` (yaw sync) and `:490-504` (road/z bounds) on the normal path.
- **Evidence:** `FourWheelVehicle::update` integrates rotation from angular
  velocity even while coasting (`crates/gameplay/src/handling.rs:920-933`),
  but the wreck path never copies it into `Car.yaw`, which is what `build`
  rotates the whole mesh by (`vehicles.rs:627-638`, wheels `:892`, lights)
  and what the vehicle camera/actor yaw use (`mission.rs:1174-1176`).
  A cruiser wrecked mid-turn therefore keeps rendering at its pre-crash
  heading while its physics heading rotates/damps during the slide; and
  with the kerb clamp also skipped, a sliding pursuit wreck can leave the
  road bounds and z-limit that the normal path enforces every frame.
  Throttle/steer zeroing and the odometer advance in the wreck branch are
  correct — only the shared post-step sync was left behind.
- **Fix:** factor the yaw sync (with its finiteness guard) and kerb bounds
  into a shared post-step block executed by both branches before return.

### VEH-2 (Medium, latent) — `ground_y` moves only the light pool and siren, not the car

- **Where:** `prologue/src/vehicles.rs:625` (`anchor = Vec3::new(p.x, 0.0, p.z)`),
  `:980` (pool at `ground_y + 0.035`), `:1078` (siren anchor at `ground_y`).
- **Evidence:** body, wheels, lenses and damage overlays are all placed
  from `anchor.y = 0`, while `vehicle.update` clamps physics to
  `ground_y + GROUND_CLAMP_HEIGHT` (`handling.rs:912-918`). With any
  `ground_y ≠ 0` (e.g. `drive(dt,…,2.0)` then `build`), the body/wheels stay
  on the y=0 plane while the headlight pool floats at y≈2.035 and the siren
  bar at y≈3.47 — visually detached from the roof. Also, a non-finite
  `ground_y` is replaced with `0.0` (`:439-440`) instead of retaining the
  previous value, so one NaN-ground frame drops the pool to the wrong plane
  on elevated ground. Current production callers pass `0.0`
  (`mission.rs:1171`, `:1295`), so this is latent, not live — but `ground_y`
  is the parameter's whole purpose.
- **Fix:** build `anchor` with `y = self.ground_y` (the mesh origin is the
  wheel-contact plane) and derive the siren anchor from that same anchor;
  on non-finite input keep `self.ground_y` unchanged.

### VEH-3 (Low) — pursuit `wrecked` syncs only at update entry; manual wreck is overwritten

- **Where:** `prologue/src/vehicles.rs:1024` (`self.wrecked = self.car.destroyed`
  at entry), `:1054-1059` (drive then unconditional siren advance).
- **Evidence:** if `Car::drive` destroys the car during this very update
  (impact damage, `:485-487`), `wrecked` remains `false` for the rest of the
  frame and the siren phase advances once. Visual impact is nil today
  because `append_siren`/`siren_color` also check `car.destroyed`
  (`:1071`, `:1091`), but any reader of the pub `wrecked` field lags a frame.
  Conversely, externally setting the pub `pursuit.wrecked = true` on a
  non-destroyed car is silently undone at the next `update` entry, resuming
  driving and siren.
- **Fix:** latch-sync after the drive
  (`self.wrecked = self.car.destroyed || self.wrecked`) before advancing
  the siren, and either honor manual wrecking as a latch or make `wrecked`
  a derived accessor instead of a pub field.

### VEH-4 (Low) — “bounded” handling read is unbounded on re-read and shadows later candidates

- **Where:** `prologue/src/handling.rs:109-118` (`read_bounded`),
  `:78-86` (`load`).
- **Evidence:** the cap is checked via `metadata().len()`, then the file is
  re-opened with unbounded `read_to_string` — the doc comment's claim that
  re-read growth is “bounded by `read_to_string`'s own growth” is false:
  nothing bounds it. A file that grows (or is replaced) between `:110` and
  `:117` bypasses the 64 MiB cap entirely, defeating the commit's stated
  purpose. Additionally `load` returns `None` on the first existing-but-
  oversized/unreadable candidate without trying later roots, so one corrupt
  oversized file in a high-priority root shadows a valid `handling.dat`
  behind it.
- **Fix:** open once and read through `Read::take(limit + 1)`, rejecting if
  the limit is exceeded; loop over candidates on read/parse failure.

### VEH-5 (Low) — hostile-input and odometer-precision hardening is incomplete

- **Where:** `prologue/src/vehicles.rs:438-439` (only dt/ground_y sanitized),
  `:456-459` (raw throttle/steer), `:451`/`464` (odometer += moved length),
  `:817-819` (`wheel_spin`).
- **Evidence:** (a) `throttle`/`steer` NaN are stored raw and forwarded to
  `set_inputs`; if the solver then yields a NaN position, `moved` is NaN and
  the odometer is poisoned permanently (`+= NaN`), after which `wheel_spin`
  and the wheel transform go NaN forever — the yaw finiteness guard fixes
  only the yaw symptom. (b) `wheel_spin` divides the ever-growing f32
  odometer by radius *before* `rem_euclid`, so precision is lost in the
  quotient first: at odometer ≈ 1e5 m the quotient spacing is already
  ~0.016 rad and spokes visibly step; the wrap helps only while the total
  is small (test uses 1234.5). (c) `PursuitCar::update` advances the siren
  for any finite dt (`:1055-1059`), including negative dt that `Car::drive`
  treats as zero.
- **Fix:** sanitize throttle/brake/steer to finite clamped ranges in
  `drive`; add `moved` only if finite; accumulate a wrapped spin distance
  (e.g. f64 modulo `radius * TAU`, or wrap the odometer by whole turns)
  instead of wrapping the quotient; clamp pursuit dt to `>= 0` for the siren.

### VEH-6 (Low) — wheel mesh still built per car per frame, even when unused

- **Where:** `prologue/src/vehicles.rs:876` (`let wheel = Self::wheel_mesh(draw_radius)`),
  `:888-890` (all wheels may `continue` for real models with attached wheels).
- **Evidence:** the commit reduces four temp buffers to one, but `wheel_mesh`
  still allocates a fresh `MeshBuf` on every `append_wheels` call for every
  car every frame — including real-model cars on which every wheel is
  skipped as attached, where the mesh is built and discarded unused. The
  added closed-tread discs also raise per-wheel vertex counts in the
  per-frame rebuild.
- **Fix:** early-out before building when no wheel will draw
  (`overlay_attached || any detached`), or cache the mesh per radius.

### Verified correct / intentional in `85babc0` (not counted)

- Wreck throttle/steer zeroing, brake-light fade and odometer advance
  (`:441-454`) behave as tested; `siren_color`/`append_siren` double-guard
  on `car.destroyed` prevents any one-frame siren leak.
- Real models skipping procedural lamps/siren while keeping detached-wheel
  overlays (`:650-656`, `:1070-1073`) is an intentional, tested tradeoff.
- `wheel_mesh` discs wind correctly for both `±X` normals
  (`prologue/src/geom.rs:205-219`), so both sidewalls are visible; spokes on
  both faces (`vehicles.rs:844-857`) work as tested.
- Empty-root guard in `push_under` (`handling.rs:54-60`) and the
  zero-dt decel guard (`vehicles.rs:478-482`) are correct.

---

## Routing plugin JS (`4e12fd2`, reviewed lightly)

### JS-1 (Low) — guard matching/holdback gaps let some serialized calls through

- **Where:** `.opencode/plugins/ferge-routing/index.js:16-17` (`callStart` /
  `partialCall`), `:133` (`new URL(event.request.url)`).
- **Evidence:** (a) `{"name":"shell"}` with no trailing comma never matches
  `callStart` (the pattern requires `\s*,` after the quoted name), so that
  serialized form is forwarded unflagged. (b) The JSON holdback
  `\ \{[^{}\r\n]{0,100}$` releases after 100 chars: a split
  `{` + 101 spaces + `"tool_calls":…` emits the `{` early, after which the
  remainder cannot match. (c) `new URL(...)` at `:133` throws on a relative
  or malformed request URL, aborting the `http.response` hook instead of
  degrading to unguarded.
- **Fix:** allow `,|}` after the quoted tool name; hold a leading `{` until
  a definitive non-prefix arrives (no 100-char cap, or a state-machine
  prefix check); wrap the URL parse in try/catch with a path-suffix fallback.

### JS-2 (Low) — held-back text tail is lost if the stream ends without a finish event

- **Where:** `.opencode/plugins/ferge-routing/index.js:63-68` (partial tail
  held in per-choice state), `:105-107` (`flush`).
- **Evidence:** when a chunk ends mid possible-markup (`… <frag`, or a
  100-char `{…` prefix), the suffix is stored in `choices` state and only
  re-emitted when a later event for that choice arrives. If the stream ends
  abruptly (no `finish_reason` event, only the `[DONE]` sentinel — which
  `replaceEventData` passes through untouched), `flush` forwards the raw
  buffer but the held tails in the `choices` map are dropped, losing the
  last fragment of ordinary text. Normal streams always send a finish
  event first, so this needs an abnormal truncation.
- **Fix:** in `flush`, after forwarding any buffered frame, emit each
  remaining choice `tail` as a final content delta (or at minimum the
  tails of choices whose last seen frame was already flushed).

Otherwise the plugin logic (split-frame suppression, structured
`tool_calls` preservation, exactly-one correction, correction not consumed
by non-SSE or failed responses, user-prompt cancellation) matches its
documentation and its 9 tests pass.

---

## Verification (targeted only, per instructions)

| Command | Result |
|---|---|
| `cargo test -p ow-gameplay --lib script::` | 42 passed, 0 failed |
| `cargo test -p ow-input --lib` | 87 passed, 0 failed |
| `cargo test -p ferge-prologue --lib -- vehicles handling` | 26 passed, 0 failed |
| `cargo test -p ferge-prologue --lib -- police_beat` | 4 passed, 0 failed |
| `node --test .opencode/tests/ferge-routing.test.mjs` | 9 passed, 0 failed |

No workspace-wide build/test was run. Two reviewer invocation typos
(multi-filter cargo syntax; package name `prologue` vs `ferge-prologue`)
were corrected and rerun — not external failures. **External failures: none.**

## Scope notes

- `docs/agent-dispatch.md` changes in `4e12fd2` are docs-only and were
  skipped as findings per tasking; they accurately describe the plugin.
- Pre-existing issues outside these four commits (e.g. the older
  `qa-vehicle-v2`/`qa-vm-v2` residuals) are not re-counted here except
  where a wave-4 commit touches the same code (IN-1, VEH-5).
