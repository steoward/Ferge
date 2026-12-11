# QA review: key rebinding (commit c8ceefa)

Scope: `crates/input/src/action.rs`, `crates/platform/src/settings.rs`,
`prologue/src/menu.rs`, `prologue/src/app.rs` as merged in `c8ceefa`
("key rebinding with conflict handling, INI persistence and a menu capture
flow"). Read-only review; no source files were modified. An unrelated asset
commit (`2f924d1`) landed on top during the review and does not touch these
files (verified with `git diff c8ceefa HEAD --stat`).

Evidence (existing suites, all green):

```
cargo test -p ow-input -p ow-platform -p ferge-prologue --lib
  ow-input:        70 passed
  ow-platform:     68 passed
  ferge-prologue: 213 passed   (includes the action.rs tests compiled a
                                second time via menu::action, see F-15)
EXIT=0
```

Verdict: the core mechanics — atomic conflict refusal, same-action dedup,
shape preservation in `ActionMap::rebind`, sorted snapshot, INI round-trip of
well-formed entries, Esc-cancel capture, and live resolution in `app.rs` —
are sound and well tested. No Critical/High defects found. The findings
below are Medium/Low: silent secondary-key loss on capture, persistence
rewrites that discard hand-edits and forward-compatible entries, hard-coded
keys that bypass the conflict system, and assorted API/edge inconsistencies
that only bite hand-edited INI files or `ow-input` consumers other than the
prologue UI.

Severity key: **M**edium = user-visible data/behaviour loss in a reachable
path; **L**ow = edge-case, API-consumer, or cosmetic issue.

---

## Findings

### F-01 (M) Capturing a key silently collapses multi-key defaults, even when re-capturing the same key

- `prologue/src/menu.rs:32-43` — defaults bind two keys to each movement
  action (`W`+`ArrowUp`, etc.) and two shifts to Sprint.
- `prologue/src/menu.rs:786-799` — `finish_capture` calls
  `ActionMap::rebind_action`, which (`crates/input/src/action.rs:569-576`)
  clears *every* key of the action and binds the single captured key.
- Evidence: open the menu, capture Move Forward and press `W` — the key it
  already has. Result: `ArrowUp` stops working, message says
  `MOVE FORWARD: W`, settings are marked dirty and the collapsed form is
  persisted (`bind.move_forward=w`). No warning that the secondary key was
  dropped. Same for Sprint: pressing either Shift leaves only that shift
  bound (`ShiftRight` stops sprinting).
- This is documented behaviour of `rebind_action` ("an action with keyboard
  and gamepad bindings ends up on one key", `action.rs:564-565`) but the UI
  gives no hint, and re-capturing "the same" binding is the most likely way
  a user discovers bindings by pressing keys.
- Fix: in `finish_capture`, if the captured key is already bound to the
  action and the action has other keys, either keep the other keys
  (use `rebind`-style move) or show a message such as
  `MOVE FORWARD: W (ARROW UP REMOVED)`. At minimum, treat capture of an
  already-bound sole key as a no-op (no dirty flag) instead of a fresh
  persist.

### F-02 (M) Settings are rewritten on every exit, even when nothing is dirty

- `prologue/src/app.rs:274-276` — `run()` calls `persist_settings()`
  unconditionally at exit (non-smoke). The in-step path correctly saves
  only when `menu.take_dirty()` is true (`app.rs:331-341`).
- Evidence: `EngineSettings::save` → `to_ini`
  (`crates/platform/src/settings.rs:173-182, 185-227`) regenerates the whole
  file from the in-memory struct. Comments, hand-added unknown
  sections/keys, and any manual edits made while the game was running are
  silently discarded on *every* normal exit, and the file mtime changes
  even for a launch-and-quit with no setting touched.
- Fix: drop the unconditional exit save, or track "settings changed since
  load" and only persist then. If the exit save exists to flush a final
  dirty state, gate it on the same dirty flag (note the final
  screenshot `step()` at `app.rs:281-285` runs *after* this save and can
  itself set dirty — that path already persists inside `step`).

### F-03 (M) First dirty save permanently erases unknown/future `bind.*` entries

- `prologue/src/menu.rs:763-773` — `load_bindings` calls
  `apply_overrides` and **discards the `OverrideReport`**. Unknown action
  names are not added to the live map; unknown key names leave the default
  in place.
- `prologue/src/app.rs:336` — on the first dirty frame (which may be an
  unrelated volume-slider change), `settings.input.bindings` is wholesale
  replaced with `menu.binding_overrides()` — only actions present in the
  live map vs. prologue defaults. Unknown-action and unknown-key entries
  from the file are gone forever.
- Evidence: a settings file from a newer build (new action/key names), or a
  hand-edited line with a typo, loads tolerantly — but changing the volume
  once rewrites the file without those lines. There is no log line either,
  because the report is dropped.
- Fix: return/log the `OverrideReport` from `load_bindings`; preserve
  unknown entries in `settings.input.bindings` when recomputing overrides
  (merge: keep entries for actions/keys the live map does not manage,
  drop only entries the player actually rebind via the UI or RESET).

### F-04 (M) Hard-coded F (`enter_exit`) is invisible to the conflict system and can be captured

- `prologue/src/input.rs:104,132` — `enter_exit` is hard-coded to `F`
  (`0x46`) in `InputState::sample`; it is not part of the binding map.
- `prologue/src/app.rs:472-485` — `sample_player_input` overwrites only
  forward/right/sprint/jump/interact/reload/shoot/aim from the binding
  map; `enter_exit` keeps the hard-coded value.
- `prologue/src/menu.rs:591-599` — capture accepts *any* newly pressed key
  with no conflict check against hard-coded keys. `F` is free in the map,
  so e.g. binding Interact (or Attack, or Jump after moving the defaults)
  to `F` is accepted.
- Evidence: pressing `F` then produces both the bound action **and**
  `enter_exit`. Mission code checks both on overlapping paths, e.g.
  `mission.rs:667` (`enter_exit || interact` skips the intro),
  `mission.rs:772` (`enter_exit || fired`), `mission.rs:862`
  (enter SUV on interact). Double-triggering is reachable purely through
  the supported UI.
- The same blind spot covers other reserved keys capturable in the menu:
  `Tab` (page switch, `menu.rs:260,617-633`), `Enter`/`E` (menu confirm,
  `menu.rs:259`). Those only affect the paused menu, so impact is lower;
  `F` has live gameplay effects.
- Fix: maintain a reserved-key set for capture (at least `Escape` —
  already cancel-only — and `F`), and either refuse those keys with the
  conflict message or fold `enter_exit` into the binding map
  (`REBINDABLE_ACTIONS`/`DEFAULT_BINDINGS`) so conflicts are detected.

### F-05 (M-Low) Hand-edited INI bypasses the conflict policy entirely

- `crates/input/src/action.rs:593-637` — `apply_overrides` applies every
  valid entry with no conflict check; its doc comment (lines 598-600)
  explicitly allows two actions to end up on one key. Test
  `overrides_replace_an_actions_keys_and_allow_shared_keys`
  (`action.rs:958-975`) enshrines this.
- `prologue/src/menu.rs:763-769` — `load_bindings` uses exactly this path,
  so `bind.move_forward=space` + the default (or explicit)
  `bind.jump=space` makes Space drive *and* jump simultaneously
  (`resolve_input`, `menu.rs:830-872`, resolves each action independently).
- This contradicts the UI promise ("key is already used by …", refused).
  It is a deliberate, documented design choice for the engine map, but the
  prologue player-facing persistence inherits it. Note the trap variant:
  if Jump and MoveForward share Space from the file, capturing Space for
  Jump is then *refused* (`conflicting_action` finds MoveForward), even
  though Jump already owns Space — the user must first move MoveForward
  away.
- Fix (if player-facing strictness is wanted): in `PauseMenu::load_bindings`,
  after `apply_overrides`, detect shared keys among `REBINDABLE_ACTIONS`
  and drop/report the later override, restoring that action's default.

### F-06 (M-Low) Gamepad bindings from the INI file load successfully but are dead in the prologue

- `crates/input/src/action.rs:212,227-232` — gamepad keys have canonical
  names (`gamepad_a`, …) and parse fine.
- `prologue/src/menu.rs:75-112` — `key_vkey` returns `None` for all
  gamepad keys (the window path does not poll them).
- `prologue/src/menu.rs:765-769` + `prologue/src/app.rs:474-476` —
  `apply_overrides` *replaces* the working keyboard binding with the
  gamepad key, and `resolve_input`'s closure then always yields `false`
  for it. The BINDINGS row still displays e.g. `JUMP: GAMEPAD A`
  (`menu.rs:813-822`), looking bound while doing nothing.
- Reachable only via hand-edited settings (capture cannot produce gamepad
  keys: the held-mask loop skips `None` vkeys, `menu.rs:243-252`).
- Fix: in `load_bindings` (prologue layer), filter overrides whose key
  has no window representation, leaving the default binding intact; or
  surface them distinctly. At minimum, do not let a hand edit silently
  unbind an action.

### F-07 (L) `rebind_action`/`apply_overrides` strip binding shape; snapshot/overrides collapse it

- `crates/input/src/action.rs:569-576` (`rebind_action`) and `:631-634`
  (`apply_overrides`) always create `ActionBinding::new(...)` — modifiers,
  `dead_zone`, and `device_id` are reset to defaults. Contrast `rebind`
  (`:553-558`), which deliberately preserves the taken binding's shape
  (tested at `:819-847` for modifiers/dead-zone/device).
- `crates/input/src/action.rs:499-511,646-657` — `bindings_snapshot`
  collapses bindings to `(action, sorted deduped keys)`, and
  `binding_overrides` emits only `keys.first()`. A map with
  `Jump -> Space+Shift` (modifier), `Jump -> Space` (plain), or
  `Jump -> [Space, GamepadA]` produces the same persisted form as plain
  `Jump -> Space`; round-tripping through settings loses the extra key and
  the modifier variant. Removed-entirely actions cannot be expressed at
  all (acknowledged at `:644-645`).
- Impact in the shipped prologue UI is nil (defaults are plain, capture is
  single-key by design — see F-01), but `ow-input` consumers using
  modifiers/analog triggers lose them silently on the two most convenient
  rebind helpers.
- Fix: document the shape reset on `rebind_action`/`apply_overrides`
  (currently only `rebind` documents preservation), or preserve shape
  from the binding currently on the target key / first binding of the
  action when collapsing.

### F-08 (L) `rebind` moves only the first duplicate binding; dedup path keeps stale `fresh`

- `crates/input/src/action.rs:579-591` — `take_binding` removes only the
  first matching `(action, key)` entry. If an action is bound to the same
  key twice with different modifiers/devices (legal via `bind`),
  `rebind(action, old, new)` moves one and silently leaves the other on
  `old` — `keys_for_action` then shows both keys. (`unbind_binding`,
  `:413-426`, removes all — inconsistent helpers.)
- `crates/input/src/action.rs:543-552` — same-action dedup path: when the
  action is already on `new_key`, the old binding is taken and discarded
  (shape lost) and the surviving `new_key` binding is **not** re-armed
  (`fresh` untouched). In `ow-input`'s `InputSystem::update`
  (`crates/input/src/input_system.rs:385-397`) that means no fresh
  `Pressed` edge is manufactured for the dedup — defensible, but
  asymmetric with the normal path (`:557` sets `fresh=true`), and
  untested.
- Related documented surprise: when the action is not bound to `old_key`
  and not to `new_key`, `rebind` *adds* a plain binding (`:553-561`)
  rather than erroring — including when the action is bound to other keys
  entirely, growing its key set.
- Fix: decide and document all-duplicates vs first-only for `take_binding`;
  in the dedup path either re-arm the surviving binding or document why
  not; consider returning an error/outcome variant for "not bound to old
  key" instead of silently adding.

### F-09 (L) `apply_overrides`: "last valid wins" breaks for aliased `custom:` names

- `crates/input/src/action.rs:608-614` — pending overrides are keyed by
  the *raw normalized string*, then applied in `BTreeMap` (lexicographic)
  order at `:631-635`.
- `Action::from_name` (`:122-129`) accepts `custom:07`, `custom:+7` and
  `custom: 7` (id is trimmed then `parse::<u32>()`), all mapping to
  `Action::Custom(7)` but producing distinct pending keys.
- Evidence: overrides `[("custom:7","k"), ("custom:07","j")]` apply
  `custom:07` first (lexicographic), then `custom:7` — final key is `k`,
  i.e. the *first* entry in input order wins, contradicting the
  documented "last valid override wins" (`:596-597`). `report.applied`
  also double-counts (2 for one action).
- Fix: key `pending` by the parsed `Action` (its canonical `name()`),
  not the raw input string.

### F-10 (L) Settings layer: a later *unknown* key name overwrites an earlier valid binding

- `crates/platform/src/settings.rs:339-348` — any non-empty
  `bind.<action>=<value>` is inserted unconditionally; validity is only
  checked later by the input layer.
- Evidence: `bind.jump=j` followed by `bind.jump=garbage` (both parsed
  fine by settings) → input layer rejects `garbage`, jump falls back to
  the *default* Space, not `j`. The settings doc claims "duplicates keep
  the last valid value" (`settings.rs:342-343`) — true only for empty
  values at this layer. For every other setting type, a value that fails
  to parse keeps the earlier value (`settings.rs:256-338`, tested at
  `:598-606`); bindings are the exception across the layer boundary.
  (Empty duplicate correctly does **not** override: guarded at
  `settings.rs:341`.)
- Fix: either validate binding names against the input vocabulary at
  load-apply time and keep the earlier valid entry, or soften the comment
  to say "last non-empty value wins at this layer".

### F-11 (L) INI writing guard is incomplete; `to_ini()` itself is unsanitized

- `crates/platform/src/settings.rs:360-372` — `clean_bindings` drops
  empty names and names containing `=`, `\n`, `\r`. That runs inside
  `sanitized()`, hence inside `save()` (`:179`) and `from_ini`
  (`:354`). Verified: newline/`=` injection cannot corrupt the file via
  the save path; `[` alone is not injectable (every binding line starts
  with `bind.`, and section injection needs a newline, which is dropped).
- But `clean_bindings` allows `;` and `#`, which the parser strips as
  comment starts *anywhere* on the line (`settings.rs:241`):
  `bind.jump=j;foo` round-trips as `jump=j` (silent truncation), and
  `bind.jump#foo=j` parses as a bare `bind.jump` with no `=` and is
  dropped. Actions/keys with internal spaces, `[`, `]`, `.`, or control
  characters other than CR/LF are likewise preserved verbatim forever.
- `to_ini()` (`settings.rs:185-227`, loop at `:223-225`) writes
  `self.input.bindings` **raw** without sanitizing — the public
  round-trip guarantee holds only for already-clean values. Callers who
  write `to_ini()` output directly (as the crate's own tests do) can emit
  a corrupt file from a binding containing `\n`.
- No length/count caps: a hand-edited file with megabyte-long or
  thousandfold `bind.*` entries is retained in the `BTreeMap`, copied
  through `clean_bindings` (trim+lowercase), `apply_overrides`
  (lowercase again, `action.rs:610-611`), and re-saved verbatim. Local-file
  trust makes this low severity, but "empty/oversized" handling is
  asymmetric: empty is dropped, oversized is immortal.
- Fix: extend `valid()` to reject `;`, `#`, `[`, `]`, and control chars
  in both halves; cap name lengths (max canonical action/key name is
  ~21 chars plus `custom:`+digits, so a small bound is safe); and make
  `to_ini` sanitize (or document that callers must pass through
  `sanitized()` first, as `save` does).

### F-12 (L) `MenuKeys::read` samples held-mask and discrete edges non-atomically

- `prologue/src/menu.rs:241-264` — the `held` bitmask is built in a loop
  over codes `0..=90` (lines 243-252); afterwards, `esc/up/down/left/right/
  enter/tab/shift` are re-queried with fresh `is_key_down` calls
  (lines 254-262), each querying some keys a second time (`is_w_down`
  etc. duplicate loop queries).
- Evidence: if Enter is pressed *between* its slot in the held loop
  (code 58) and the `enter` read (line 259) — the exact key used to start
  capture — that frame has `enter=true` but no Enter bit in `held`.
  Capture starts; `prev.held` (set at `menu.rs:587`) lacks Enter; the
  next frame Enter is still down and now appears in `held` →
  `pressed` includes Enter → capture finishes immediately, binding
  Enter to the selected action. The window is microseconds per frame, so
  this is rare, but it is structural: discrete edges and the bitmask can
  disagree within one snapshot. The same applies in reverse for Esc
  (cancel still works via the discrete edge, which is checked first at
  `menu.rs:592`).
- Compounding factor: `NativeWindow::is_key_down`
  (`crates/platform/src/window.rs:537-549`) is
  `GetAsyncKeyState(...) || tracked` — global, not focus-gated. A capture
  left open while alt-tabbing can be completed by key presses intended
  for another application.
- Fix: derive the discrete fields from the same held snapshot (single
  pass): `esc = held>>48 & 1`, `enter = bits 58 or 4`, `up = bits 66 or
  22`, etc. That makes `MenuKeys` internally consistent by construction.

### F-13 (L) Mouse pointer can change the settings selection while capturing; capture branch runs before the closed-menu check

- Keyboard page/row navigation while capturing is correctly blocked:
  `prologue/src/menu.rs:591-599` returns before Tab/Up/Down handling, and
  capture survives frames with no key pressed (verified by reading:
  neither branch mutates `capturing` when `pressed==0` and no Esc edge).
- But `prologue/src/app.rs:411-413,523-552` — `update_menu_pointer` runs
  after `menu.update` and calls `menu.set_selected(...)` on hover/click
  (`app.rs:541-549` → `menu.rs:353-362`). While capturing, moving the
  mouse re-selects rows on the INPUT page (and an LMB click both selects
  a row *and* satisfies capture as `MouseLeft`, since mouse buttons are
  in the held mask). The "PRESS KEY FOR …" text keeps showing because it
  is the BINDINGS row's value (`menu.rs:802-807`), while the cursor may
  sit on RESET DEFAULTS; the captured key still applies to the
  `binding_action` index, not the hovered row.
- Latent: `handle` checks `capturing` (line 591) *before* the
  `!self.open` early return (line 613), and `open` is a pub field
  (`menu.rs:268`). All in-crate close paths go through `close_menu`
  (`menu.rs:373-380`, which clears capturing), so this is unreachable via
  the app today — but any external `menu.open = false` would leave a
  zombie capture consuming keys while invisible.
- Fix: early-return in `update_menu_pointer` while `menu` is capturing
  (needs a pub accessor), and/or check `!open` before the capture branch
  in `handle`.

### F-14 (L) Fresh-edge semantics can leak one spurious action press on the resume frame

- `prologue/src/menu.rs:786-792,742-748,763-772` — successful capture,
  RESET, and `load_bindings` reset `binding_edges` to all-false. The next
  `resolve_input` therefore reports a held Jump/Interact/Reload key as a
  fresh edge (this mirrors `ActionMap`'s `fresh` design,
  `action.rs:187-189`, and is tested at `menu.rs:1623-1639` to fire after
  `load_bindings`).
- `prologue/src/app.rs:247-252,326,359` — frame order is
  `sample_player_input()` (consumes edges) → `step()` → `menu.update()`
  (may close the menu) → mission update gated on `!menu.open`. If the
  close-by-Esc frame is the *first* sample after a capture finished on
  the previous frame with the new jump key still physically held, the
  spurious edge lands in `input.jump` on exactly the frame the mission
  resumes — the character jumps (or interacts/reloads) once.
- Related consumer note in `ow-input` (pre-existing, not part of c8ceefa):
  `InputSystem::update` (`crates/input/src/input_system.rs:385-397`)
  leaves `fresh` armed when `binding_state` returns `None` (modifier
  mismatch / no matching device / key idle), so a binding added long
  before its device appears still manufactures a `Pressed`; and a key
  released before the first update after binding yields a bare
  `Released` for an action that was never pressed in this map.
- Fix: in `finish_capture`, seed `binding_edges` from the keys held in
  `self.prev.held` for the *new* bindings instead of all-false, or
  suppress edge actions on the frame the menu transitions to closed.

### F-15 (L) `#[path]` inclusion of `action.rs` in the prologue: in sync, but fragile

- `prologue/src/menu.rs:16-25` — `#[path = "../../crates/input/src/action.rs"]
  pub mod action;` compiles the *same file* into `ferge-prologue` as
  `menu::action`. `prologue/Cargo.toml:17-28` has no `ow-input`
  dependency, and `crates/input/src/lib.rs:1-7` compiles it as
  `ow_input::action`.
- Verified good:
  - **Sync is guaranteed textually** — one source file, rustc tracks it as
    a dependency of the prologue target, so edits rebuild both crates.
    The test run proves both compilations: the identical
    `action::tests::*` names appear under `ow-input` (70 tests) and under
    `menu::action::tests::*` in `ferge-prologue --lib` (213 tests).
  - **No duplicate-symbol risk today**: symbols are mangled per-crate; the
    root `ferge` binary (`Cargo.toml:40`, `src/lib.rs:14`) uses
    `ow_input::*` and does not link the prologue, and the prologue binary
    does not link `ow-input`. The two `Action`/`Key`/`ActionMap` types are
    nominally distinct, so accidental cross-crate passing is a compile
    error, not silent UB.
- Risks:
  - **Packaging**: the included file lives *outside* the `ferge-prologue`
    package root (`prologue/../../crates/…`). `cargo package`/publish of
    the prologue alone cannot include it; a copied standalone `prologue/`
    tree will not build. (`publish = false` today masks this.)
  - **Crate-relative assumptions**: `action.rs` currently uses only `std`
    (its inclusion precondition, `menu.rs:20-21`). Any future
    `crate::…` reference, `cfg(feature = …)` tied to `ow-input`, or
    edition/lint divergence between the two crates breaks the prologue
    build in confusing ways. `pub(crate) fresh` (`action.rs:189`) also
    silently changes meaning: `ow-input`-crate visibility in one
    compilation, `ferge-prologue`-crate visibility in the other.
  - **Type duplication trap**: if `ferge-prologue` ever adds a real
    `ow-input` dependency while keeping the `#[path]` module, the compiler
    will present two identically-named `Action` types — a common source of
    long debugging sessions.
- Fix (longer term): depend on `ow-input` properly from the prologue and
  delete the `#[path]` module (the crate's `lib.rs` already re-exports
  `action`); or move `action.rs` into a tiny shared crate both depend on.
  Short term: add a CI check that `cargo test -p ferge-prologue --lib`
  exercises `menu::action::tests` (it currently does) and a comment
  warning that `action.rs` must stay crate-root-agnostic.

---

## Verified correct (no action needed)

**`ActionMap::rebind` / `rebind_action` atomicity and conflicts**
(`crates/input/src/action.rs:486-576`). Both helpers check
`conflicting_action` *before* any mutation and return
`Err(Conflict{..})` with the map untouched — tested at `:871-900` and
`:902-919`, including the unbound-action-onto-busy-key case. Same-action
targets dedup instead of erroring (`:543-552`, tested at `:849-869`);
different-action targets report the conflicting action deterministically
(min by action name, `:492`). `rebind` preserves modifiers, dead zone,
and device id from the moved binding and re-arms `fresh`
(`:553-558`, tested at `:819-847`).

**Snapshot / overrides round-trip for well-formed data.**
`bindings_snapshot` sorts actions by name and keys by key code, deduping
(`:499-511`, tested at `:921-936`). `apply_overrides` fully pre-validates
into a pending map before touching the live map, skips unknown
names, reports them sorted/deduped, and last-valid-wins for ordinary
names (`:601-637`, tested at `:938-956`; the one exception is F-09).
Empty action/key strings are reported as unknown `""` and never applied;
empty values in the INI layer do not override earlier valid duplicates
(`settings.rs:341`). `binding_overrides` is minimal against defaults
(tested at `:977-1002`) and its output re-applies to an equal map
(through the one-key-per-action collapse noted in F-07).

**Settings persistence** (`crates/platform/src/settings.rs`).
`bind.*` lines are written sorted by action name (guaranteed by the
`BTreeMap` field type, `:79`, iterated at `:223-225`), only for changed
actions. Loading tolerates a leading UTF-8 BOM (`:236`), `;`/`#` full-line
and trailing comments (`:241`), duplicate keys (last non-empty wins,
`:339-348`), other-section `bind.*` lines (ignored), and unknown
sections/keys. `save()` writes atomically via the sanitized clone
(`:173-182`); entries that would corrupt the INI via newline/`=` are
dropped by `clean_bindings` (`:360-372`, tested at `:532-558`). Caveats
are F-10/F-11.

**Menu capture flow** (`prologue/src/menu.rs:577-599,727-752,786-823`).
Keys already held when capture starts do not self-trigger: `prev` is
snapshotted at the top of `handle` on the entry frame, and `pressed` is
computed against it — pressing Enter to start, then releasing and
pressing the target key, is the tested happy path
(`:1428-1460`). Multiple keys in one frame resolve deterministically to
the lowest key code (`first_pressed_key`, `:117-122`, tested at
`:1462-1478`). Esc cancels with precedence over any other key pressed the
same frame, stays in the settings view, and does not dirty
(`:1504-1524`). Capture survives no-key frames indefinitely. Conflict
message text is correct: `"<KEY> IS USED BY <ACTION>"`
(`:140-142`), backed by the atomic refusal in F-05's other path and
tested at `:1481-1502` (no dirty flag on refusal). Enter on RESET DEFAULTS
restores defaults, resets edges, sets restored-message and dirty
(`:742-748`, tested at `:1546-1569`). Keyboard page navigation is fully
blocked while capturing (`:591-599` returns before Tab handling) — the
mouse-pointer caveat is F-13.

**Live resolution** (`prologue/src/app.rs:165-181,331-341,472-486`).
Overrides are applied once at startup via `load_bindings`. Each frame,
`sample_player_input` overwrites exactly the eight rebindable fields
(forward/right/sprint/jump/interact/reload/shoot/aim) from
`resolve_input` and leaves mouse-look (`look_yaw/pitch`, `mouse_dx/dy`),
sensitivity, and `enter_exit` from `InputState` untouched — mouse-look is
unaffected by rebinding. Movement axes cancel on opposing keys
(`menu.rs:861-864`); sprint/attack/aim are held-level, jump/interact/
reload are single edges via `BindingEdges` (`menu.rs:852-859`, tested at
`:1602-1640`). Vehicle driving shares `forward`/`right`/`jump`
(throttle/brake/steer/handbrake, `prologue/src/mission.rs:1078-1081`), so
rebinding movement or jump *does* retarget driving — there are no separate
prologue vehicle bindings (`Vehicle*` actions exist in the enum but are
neither in `DEFAULT_BINDINGS` nor resolved); sprint does not affect the
car. `enter_exit` remains hard-coded `F` (see F-04). In-step saving happens
only on `take_dirty()` (caveat F-02), and smoke runs bypass both
`sample_player_input` and `menu.update`, so bindings cannot leak into
scripted runs.

**`#[path]` sync.** See F-15 — currently sound; evidence is the duplicated
passing test sets in both crates.
