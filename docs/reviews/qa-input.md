# QA Review — Input Hardening (commit `57828b0`)

Scope: `crates/input/src/{action,device,input_system}.rs` as changed by
`57828b0` ("fix(input): restore edge detection, accumulate mouse delta,
cross-device bindings, deterministic actions, radial dead zone, focus loss
and axis cancellation"). Read-only review; no source files were modified.
Traces below are deterministic code paths cited by file:line; no new tests
were added (per read-only constraint), so uncovered paths are called out
against the shipped suite.

Evidence run:

```text
$ cargo test -p ow-input
test result: ok. 36 passed; 0 failed; 0 ignored
```

## Verdict

The headline fixes hold on their happy paths: update-then-snapshot ordering
restores `Pressed -> Held -> Released` for actions, priority merge is
order-independent, mouse delta accumulates, radial dead-zone rescaling is
continuous at the edge, mouse/gamepad button access is bounds-safe, and
opposite-axis cancellation is correct including the
one-direction-`Pressed`/other-`Released` case. The confirmed issues are
around the consume-in-`update()` design: several public getters only work
*before* `update()` while their siblings only work *after* it, analog
gamepad bindings and binding modifiers/`dead_zone` are silently dead,
focus loss does not cover gamepads, and endpoint-only sampling drops
sub-frame taps.

| # | Severity | Finding |
|---|----------|---------|
| F1 | High | `is_mouse/gamepad_button_just_pressed` always false and `get_mouse_wheel()` always 0 after `InputSystem::update()` |
| F2 | Medium | Analog action bindings (`GamepadLeft/RightTrigger`, `GamepadLeft/RightStick`) can never fire via the analog setters |
| F3 | Medium | `ActionBinding.modifiers` and `ActionBinding.dead_zone` are stored but never consulted |
| F4 | Medium | Focus loss leaves gamepads (buttons/sticks/triggers), wheel, position, and text untouched; action states stay stale until next `update()` |
| F5 | Medium | Endpoint-only sampling loses sub-frame transitions: press+release in one frame, focus-loss+re-press, release+re-press |
| F6 | Medium | Cross-device leakage: keyboard poll is ungated over mouse/gamepad codes, and bindings OR across all devices with no device scoping |
| F7 | Medium | Mouse position/wheel setters unsanitised (NaN/Inf poison) and unprimed (first absolute placement deltas from origin) |
| F8 | Low | Binding lifecycle edges: bind-while-held never yields `Pressed`; unbind-while-held yields no `Released`; unbind nukes all actions on a key |
| F9 | Low | Sanitised setters bypassable via pub fields; trigger getter/threshold and dead-zone NaN handling inconsistent |
| F10 | Medium | No public feed path into `InputSystem` (pre-existing): all in-crate tests drive private fields an external caller cannot reach |

## Confirmed bugs

### F1 — High: post-update snapshot is inconsistent — button `just_pressed` wrappers and wheel are dead after `update()`

- Where: `crates/input/src/input_system.rs:137-143` (`is_mouse_button_just_pressed`),
  `:181-188` (`is_gamepad_button_just_pressed`), `:121-127` (`get_mouse_wheel`);
  consumed by `update()` at `:245-250`; device edges at
  `crates/input/src/device.rs:108-118`, `:214-224`, wheel reset at `:120-128`.
- Evidence: `InputSystem::update()` resolves action states first
  (`input_system.rs:216-238`), then snapshots every device
  (`:242-250`: `prev_buttons = buttons`, `prev_wheel = wheel; wheel = 0.0`).
  The action queries work after `update()` because they read the stored
  `action_states` map (`:48-70`). The mouse/gamepad button wrappers instead
  delegate to the *live device* (`m.is_just_pressed(button)`), which after
  snapshotting is `buttons && !prev_buttons` with `prev_buttons == buttons`
  — false for every button, pressed or not. Same for wheel:
  `get_mouse_wheel()` reads `m.wheel`, which `Mouse::update()` just zeroed;
  the consumed value sits in `prev_wheel` (`device.rs:126`), which
  `InputSystem` never exposes. So in the canonical
  poll → `update()` → read-all-input loop these three getters always
  return `false`/`0.0`. They only work if read *before* `update()` — while
  `get_mouse_delta()` (`:113-119`, and `ActionState` queries) only work
  *after* it. The shipped test even encodes the split phase without
  flagging it: wheel is asserted pre-update and delta post-update
  (`input_system.rs:598-612`). Device-level docs state neither phase.
- Recommended fix: snapshot frame-consumed values during `update()`, the
  way `delta` already is — e.g. store per-mouse `wheel_delta` (copy of
  `wheel` before zeroing) and `just_pressed`/`just_released` bitsets
  captured before the device snapshot, and have the wrappers read those.
  Add regression tests in canonical order
  (set → `update()` → assert `is_*_just_pressed`/`get_mouse_wheel()`).

### F2 — Medium: analog gamepad action bindings can never fire

- Where: `crates/input/src/input_system.rs:333-344` (gamepad range →
  `button = key_code - 75`), `crates/input/src/action.rs:88-93`
  (`GamepadLeftTrigger`=81, `GamepadRightTrigger`=82, `GamepadLeftStick`=87,
  `GamepadRightStick`=88), vs. analog setters at
  `crates/input/src/device.rs:258-280`.
- Evidence: the mapping sends those four keys to digital slots
  6, 7, 12, 13 of `Gamepad.buttons[16]`. But `set_left/right_trigger()`
  only write the `f32` fields and `set_left/right_stick()` only write the
  `Vec2` fields — neither touches `buttons[6/7/12/13]`. `key_state()`
  polls only `buttons`/`prev_buttons`, so a trigger pulled to 1.0 or a
  deflected stick never produces `Pressed/Held/Released` for an action
  bound to those keys. Only a manual `set_button(6/7/12/13, …)` (no
  in-repo caller does this) would fire them. `Binding.dead_zone` cannot
  rescue this either — it is ignored (F3). The trigger-threshold helpers
  (`device.rs:234-242`) exist but are not wired into action resolution.
- Recommended fix: in `key_state()`/update-resolution, special-case the
  trigger keys (pressed = `trigger > binding.dead_zone` with a stored
  previous-trigger value for edges) and decide stick semantics explicitly
  (click slot vs. deflection threshold). Add tests driving
  `set_left_trigger(1.0)` / `set_left_stick(…)` into bound actions.

### F3 — Medium: binding `modifiers` and `dead_zone` are silently ignored

- Where: `crates/input/src/action.rs:67-73` (fields), `:146-154`
  (builders), consumed at `crates/input/src/input_system.rs:232-234`.
- Evidence: the resolution loop reads only `binding.action`:
  `merge_action_state(&mut action_states, binding.action, state)`.
  Nothing in the crate reads `binding.modifiers` or `binding.dead_zone`
  outside the builder test (`action.rs:298-313`, which only asserts the
  fields round-trip). A binding `Jump = Shift+Space` therefore fires on
  bare Space, and `with_dead_zone(0.9)` changes nothing — silently.
- Recommended fix: either implement the checks (modifiers from
  held `ShiftLeft/Right`/`Control*`/`Alt*` keyboard state in
  `key_state()`; `dead_zone` per F2) with tests, or remove/deprecate the
  fields and document them as inert. Silently accepting them is the worst
  option.

### F4 — Medium: focus loss is incomplete

- Where: `crates/input/src/input_system.rs:206-213` (`handle_focus_lost`).
- Evidence: it clears keyboards (`Keyboard::clear`, `device.rs:69-71`)
  and mouse buttons only.
  - Gamepads are untouched: buttons stay held (`Held` forever if polling
    stops while unfocused), sticks/triggers keep their last deflected
    values — even though `Gamepad::clear_buttons()` exists
    (`device.rs:254-256`) and is never called by the system. Stick
    getters are not consumed by `update()`, so a deflected stick reads
    deflected indefinitely after focus loss.
  - Mouse wheel/position are not reset: a wheel-spin accumulated before
    focus loss survives until the next `update()` consumes it into the
    inaccessible `prev_wheel` (F1); `prev_position` is kept, so the first
    post-refocus delta includes cursor travel while unfocused (F7).
  - `text_input` is not cleared (`:190-200`).
  - `action_states` is not cleared synchronously: queries between
    `handle_focus_lost()` and the next `update()` still report the stale
    `Pressed/Held` states (the doc at `:202-205` only promises the
    *next* update). The shipped test assert
    `focus_loss_releases_held_keys_once` (`:498-525`) covers only the
    keyboard+mouse happy path.
- Recommended fix: also clear gamepad buttons and zero sticks/triggers,
  zero pending wheel, and re-prime mouse `prev_position` on focus gain
  (or in `handle_focus_lost`); document the one-frame stale-action window
  or clear `action_states` eagerly. Add a gamepad focus-loss test.

### F5 — Medium: endpoint-only sampling drops sub-frame transitions

- Where: `crates/input/src/input_system.rs:289-301` (`edge_state`),
  `:320-347` (polls only current-vs-previous `bool`s); codified at
  `:527-539`.
- Evidence: every device is a polled `bool` snapshot; `edge_state` sees
  only the endpoints at `update()` time. Consequences, each deterministic:
  - Press then release between updates → no `Pressed`, no `Released`
    (the shipped test `press_and_release_within_one_frame_has_no_net_state`
    asserts exactly this silent drop). A tap shorter than a frame — easy
    at low FPS or when a batch of OS events is applied before one
    `update()` — is lost with no signal.
  - Focus loss + re-press before the next `update()`: `handle_focus_lost`
    sets `keys=false` keeping `prev=true`; re-press sets `true`; next
    update computes `pressed=true, previous=true` → `Held`. Both the
    `Released` and the new `Pressed` are lost; a discrete action
    (Jump/Interact) on re-press never fires (movement "works" via Held,
    masking the miss).
  - Release+re-press while held within one frame is likewise invisible
    (stays `Held`) — benign for movement, lossy for edge consumers.
  This is a model limitation rather than a regression from `57828b0`, but
  the commit's "restore edge detection" claim does not cover it, and it is
  undocumented.
- Recommended fix: latch transitions — record pending press/release
  events in the setters (or an event queue) consumed by `update()`, so a
  sub-frame tap yields `Pressed` one frame and `Released` the next (the
  single-`ActionState` enum cannot represent both at once). At minimum,
  document "taps shorter than a frame are dropped" on `update()` and the
  device setters.

### F6 — Medium: cross-device resolution leaks namespaces and ignores device identity

- Where: `crates/input/src/input_system.rs:311-344`; binding shape at
  `crates/input/src/action.rs:67-73`.
- Evidence:
  - The keyboard loop (`:312-318`) is unconditional for every
    `key_code < 256`, while mouse (`:322`) and gamepad (`:335`) ranges are
    gated. So a `MouseLeft` binding (code 70) also reads
    `keyboard.keys[70]`, and a `GamepadA` binding (75) also reads
    `keyboard.keys[75]`. The public feeder is raw `u8`
    (`Keyboard::set_key(key: u8)`, `device.rs:61-63`), and the repo's own
    platform layer uses Windows VK codes (`crates/platform/src/window.rs:10-28`,
    e.g. `KEY_W = 0x57` = 87, `VK_K` = 75): any integrator feeding VK codes
    (or any raw index ≥ 70) drives mouse/gamepad actions from the keyboard,
    and the priority merge lets such a ghost `Pressed` mask a real
    gamepad `Released` (`:264-287`).
  - For in-range codes all devices are OR-merged (loops at `:312`,
    `:324`, `:337`): a `GamepadA` jump binding fires from *any* gamepad,
    `MouseLeft` from any mouse, because `ActionBinding` has no device id
    — even though the stick/trigger/button getters are per-device
    (`input_system.rs:145-188`, keyed by `gamepad_id`). Player 2 pressing
    A triggers Player 1's action; a second device's edge is masked by the
    first's under priority merge.
- Recommended fix: gate the keyboard loop to true keyboard codes
  (`0..=Key::ArrowRight` = 69) like the other ranges, and/or make the
  loops mutually exclusive by range. Add an optional device filter to
  `ActionBinding` (or document single-device OR semantics loudly). If VK
  feeding is intended, provide a VK→`Key` translation instead of raw
  ordinal overlap.

### F7 — Medium: mouse setters unsanitised and unprimed

- Where: `crates/input/src/device.rs:120-133` (`update`/`set_position`),
  `:135-152` (`move_by`/`add_wheel`); contrast platform anchor priming at
  `crates/platform/src/window.rs:1056-1080`.
- Evidence:
  - Unlike the gamepad setters hardened in the same commit
    (`clamp_axis` NaN→0 at `device.rs:187-193`, trigger NaN guard at
    `:266-280`), `set_position`/`move_by`/`add_wheel` accept NaN/Inf
    verbatim. `set_position(NaN, y)` → `update()` computes
    `delta = NaN`, then `prev_position = NaN` (`:123-124`), so the
    *next* frame's delta is also NaN (`finite - NaN`) even after the
    caller restores a finite position — the poison outlives the bad input
    by a frame. Inf behaves symmetrically (`finite - Inf = -Inf`).
    `add_wheel(NaN)` poisons `prev_wheel` similarly (hidden by F1 at the
    system level). Pub fields (`position`, `wheel`, `device.rs:79-88`)
    allow bypassing even a fixed setter.
  - Unprimed origin: `Mouse::new` sets `prev_position = ZERO`
    (`:94-95`), so the first absolute placement — e.g. the OS cursor at
    screen centre (960, 540) — yields a giant first `delta` on the first
    `update()` (codified at `device.rs:328-333`). The platform window's
    own `mouse_delta()` correctly returns `(0,0)` with no anchor and then
    anchors (`window.rs:1064-1067`); `ow-input` has no equivalent priming
    or `reset_delta` API. Same effect after focus regain (F4).
- Recommended fix: sanitise per-component like `clamp_axis` (non-finite
  `move_by` component ignored; non-finite `set_position` keeps previous
  position), and prime `prev_position` on first placement / provide a
  reset. Add tests: NaN position for one frame then finite → delta finite
  from the following frame at the latest, no NaN ever exposed.

### F8 — Low: binding lifecycle edges

- Where: `crates/input/src/input_system.rs:40-46` (bind/unbind),
  `:215-238` (map rebuilt per update); `crates/input/src/action.rs:180-182`.
- Evidence:
  - Bind while held: press Space and `update()` with no binding (device
    snapshot still advances, `:242-244`), then `bind_action(Jump, Space)`;
    next update sees `pressed=true, previous=true` → `Held`, never
    `Pressed`. A just-pressed fired during that hold is missed forever.
  - Unbind while held: next update the action simply vanishes — no
    `Released` edge (asserted at `:483-496`). Consumers waiting on
    `is_action_just_released` for cleanup (charge attacks, sprint-off)
    never fire; and until that next `update()`, queries still return the
    stale held state because `unbind_action` doesn't touch
    `action_states`.
  - `unbind_action(key)` removes *every* action bound to that key
    (`ActionMap::unbind_key`), despite the name — `Space→Jump` and
    `Space→Interact` cannot be unbound individually (codified at
    `action.rs:247-260`).
- Recommended fix: document held-bind/unbind semantics, or synthesise
  `Pressed` on first frame after a binding appears over a held key and
  `Released` when the last binding for a held action is removed. Add a
  per-action unbind API. Low severity: rebinding mid-hold is rare.

### F9 — Low: pub-field bypass and inconsistent non-finite handling

- Where: `crates/input/src/device.rs:30-34`, `:78-88`, `:155-166` (all
  device fields pub); `crates/input/src/input_system.rs:163-170`
  (`get_gamepad_trigger` returns the raw field);
  `crates/input/src/device.rs:170-175`, `:234-242`.
- Evidence:
  - Setters sanitise, but every field is pub, so direct assignment
    bypasses it: `gamepad.left_trigger = f32::NAN/Inf/2.0` leaks verbatim
    through `InputSystem::get_gamepad_trigger` (no getter-side clamp),
    and `is_left_trigger_pressed` then reports `Inf` as pressed even at
    threshold 1.0. (Sticks via pub field are *safe* — the getter's
    non-finite-length check at `device.rs:177` fails closed — which makes
    the trigger path the inconsistent one.)
  - `is_*_trigger_pressed(threshold)`: threshold is `clamp(0,1)`ed with
    no NaN guard (`:235`, `:240`), unlike the trigger setters
    (`:266-280`, NaN→0). `clamp` with constant bounds does not panic on a
    NaN self (it propagates NaN), so `trigger >= NaN` is false — fail
    closed, but by accident of `clamp` semantics rather than by code.
  - Dead-zone NaN/Inf via the pub `*_dead_zone` fields maps to 0.0
    (`:171-175`) — fail *open* (pass-through), asymmetric with NaN sticks
    failing closed to `ZERO`.
- Recommended fix: make device fields private with accessors (or sanitise
  in the getters: clamp trigger in `get_gamepad_trigger`, NaN-guard
  thresholds, decide dead-zone NaN → `ZERO` output for fail-closed
  symmetry).

### F10 — Medium (pre-existing): no public way to feed an `InputSystem`

- Where: `crates/input/src/input_system.rs:7-14` (private
  `RwLock<Vec<…>>` fields), `:28-38` (only `add_*` by value).
- Evidence: once a `Keyboard/Mouse/Gamepad` is `add_*`ed it is unreachable —
  there is no `set_key`/`mouse_move`/`poll_gamepad` on `InputSystem` and no
  device accessor. Every shipped test drives the system through private
  field access (`system.keyboards.write()[0].set_key(…)`,
  `system.mice.write()[0].set_button(…)`, e.g. `:360-363`, `:507`,
  `:547`, `:567`) which is only possible from inside the crate. Grep shows
  no in-repo consumer of `InputSystem` outside `crates/input` (the
  `ow-input` dependency in `crates/gameplay` is unused for it), and a
  by-value `add_keyboard(kb)` plus a caller-retained clone mutates only
  the clone. This pre-dates `57828b0`, but it is why F1's broken wrappers
  were never exercised through the public API.
- Recommended fix: add feed methods on `InputSystem`
  (`set_key(device, code, pressed)`, `set_mouse_position/move_by`,
  `set_gamepad_*`, or a platform poll bridge from `ow-platform`'s
  `Window`/`GamepadState`), and rewrite at least the system tests to use
  only public API.

## Verified correct (mission checklist)

- **Frame edges `Pressed -> Held -> Released`:** resolve-then-snapshot
  order at `input_system.rs:215-251` with `edge_state` (`:289-301`) gives
  exactly one `Pressed` frame, then `Held`, then one `Released` frame for
  keyboard, mouse, and gamepad actions; covered by
  `action_edge_states_across_frames`, `mouse_buttons_drive_actions`,
  `gamepad_buttons_drive_actions`, and device-level edge tests.
- **Priority merge `Pressed > Held > Released`:** `state_priority` +
  `merge_state`/`merge_action_state` (`input_system.rs:260-287`) is
  order-independent (sorted `key_codes()`, `action.rs:196-200`); both
  key-order directions tested (`pressed_edge_wins_over_held_…`), and
  `Held > Released` keeps a multiply-bound action active when one key is
  released while another is held (`:413-421`). Note the intended
  consequence: per-binding edges are not representable — if one binding
  presses while another releases in the same frame the action reports
  only `Pressed`; under OR semantics the action never went inactive, so
  this is correct-by-design, not a bug.
- **`get_action_axis` with one direction `Pressed` and the other
  `Released`:** correct. States are stored per action, merge is only
  within an action, and `is_active_state` (`:260-262`) counts
  `Pressed|Held` active and `Released` inactive, so
  Forward=`Pressed`, Backward=`Released` → `+1.0`; both active → `0.0`;
  covered by `opposite_directions_cancel_on_axis_but_keep_individual_states`
  (`:450-481`, incl. press-S/release-W → `-1.0`). Individual action states
  are preserved while the axis cancels (`:78-87`).
- **Mouse delta sign/accumulation/absolute mode:** `delta = position -
  prev_position` computed before the snapshot (`device.rs:120-128`);
  right/down positive; multiple `move_by` between updates net-accumulate
  through `position` (`:136-138`, test `device.rs:344-350`);
  `set_position` is absolute by overwrite (`:131-133`, only the final
  value vs. last frame's position matters). Post-update reading is the
  correct phase for delta — contrast F1 for wheel.
- **Radial dead-zone continuity:** `apply_stick_dead_zone`
  (`device.rs:170-185`) returns `ZERO` at `length <= dead_zone` and
  `(length-dz)/(1-dz)` rescaled just above it, so output → 0 continuously
  at the edge (no jump; the pre-hardening pass-through jump is gone) and
  reaches magnitude 1 at full deflection; diagonal `length > 1` saturates
  to unit magnitude, matching `ow-platform`'s radial helper
  (`crates/platform/src/xinput.rs:135-145`). `dz >= 1.0` short-circuits
  before the division, so no div-by-zero.
- **Button bounds / hostile indices:** mouse (`device.rs:104-144`) and
  gamepad (`:210-252`) accessors/setters all use `.get()` — indices
  8..=255 / 16..=255 are ignored, not panics (tests at `:372-380`,
  `:451-459`). Keyboard direct indexing (`:45-63`) *looks* unguarded but
  cannot panic: the key is `u8` (max 255) into a `[bool; 256]`. Hostile
  `gamepad_id: u32` returns defaults (`input_system.rs:145-188`, test
  `:581-596`); `Key::from_key_code(u32::MAX)` → `None`;
  `apply_stick_dead_zone` clamps/sanitises dead-zone and non-finite stick
  lengths without panicking; all `f32::clamp` calls use constant bounds.
  No panic path was found in any public setter or getter.
- **Focus-loss happy path:** held keyboard/mouse inputs report
  `Released` exactly once on the next update (`input_system.rs:498-525`),
  and a second update does not re-fire — the gaps are F4/F5.

## Minor notes

- `ActionState::DoubleTap` has priority 4 (`input_system.rs:269`) but is
  never produced by `edge_state`, and `is_active_state` excludes it — dead
  code that would silently report inactive if ever emitted.
- `InputSystem` lacks `is_mouse_button_just_released` /
  `is_gamepad_button_just_released` wrappers (device level has them,
  `device.rs:114-118`, `:220-224`); system users cannot query those edges
  at all (compounds F10).
- `get_movement_axis`/`get_camera_axis` (`input_system.rs:89-103`) return
  `(1, 1)` diagonals of length √2 — document that callers must normalise,
  or normalise.
- `get_action_axis(a, a)` returns `0.0` even when `a` is pressed (both
  operands are the same active state); a debug assert would catch misuse.
- `ActionMap::bind` does not dedupe (`action.rs:169-174`): binding the
  same action+key twice inflates `binding_count` (resolution is
  idempotent, so harmless).
- `InputSystem::update()` holds no lock against concurrent `update()`
  calls: two threads racing in the read phase both resolve the same edge
  (`Pressed` twice) before either snapshots. Single-threaded frame-loop
  use only — document or guard with a `Mutex`.
- Keyboard indexing style (`device.rs:45-63`) should switch to `.get()`
  like mouse/gamepad for consistency/future-proofing, even though it is
  provably panic-free today.
