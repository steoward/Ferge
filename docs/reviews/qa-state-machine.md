# Adversarial QA — animation state machine (commit `9fb6dfe`)

Scope: `crates/animation/src/state_machine.rs` (new) and the
`map_playback_time` extraction in `crates/animation/src/clip.rs` (commit
`9fb6dfe`). Related code consulted: `blend.rs` (`Pose`, `BlendMask`,
`cross_fade`), `morph.rs` (`MorphWeights::apply_mask`), `lib.rs` exports.

Method: full read of both files plus `git show 9fb6dfe` for the pre-extraction
`AnimationClip::map_time`; baseline `cargo test -p ow-animation` (**72 passed**);
adversarial probes executed from a throwaway crate in
`%TEMP%\opencode\qa-sm-probe` (path-depends on `ow-animation`/`ow-math`, not in
the repo). Probe IDs (P1…P18) below refer to that run; quoted values are its
actual output. No source files were modified by this review.

Severity key: HIGH = silent pose/data corruption in plausible use;
MEDIUM = wrong behaviour in plausible authoring patterns;
LOW = edge inputs, authoring-error traps, or documentation contradictions;
INFO = spec'd behaviour that is easy to misread.

## Findings summary

| # | Sev | Finding | Location |
|---|-----|---------|----------|
| F1 | HIGH | Layer bone-count mismatch silently drops base bones / leaks masked-out upper bones; output length ≠ `bone_count()`; doc claim false | `state_machine.rs:660-679`, `blend.rs:286` |
| F2 | MEDIUM | Wildcard `any` self-transition livelocks: clock + fade restart every update, pose frozen, t=0 events repeat | `state_machine.rs:246-255, 551-559, 447-464` |
| F3 | MEDIUM | Missing / zero-duration clip ⇒ progress forced to 1.0, all events ≤1.0 fire instantly | `state_machine.rs:486-495` |
| F4 | MEDIUM | NaN parameter is simultaneously "flag on" and neither > nor < anything; triggers `Flag` transitions | `state_machine.rs:61-86, 143-156` |
| F5 | MEDIUM | Default all-ones upper-layer mask overwrites unauthored base bones/morphs with identity | `state_machine.rs:587-589, 526-535`; `blend.rs:12-17, 285-296` |
| F6 | LOW | Event `normalized_time` unvalidated: <0 fires at entry, >1 fires late, NaN/∞ never fire | `state_machine.rs:161-166, 212-216, 501` |
| F7 | LOW | Negative-speed playback: event at 0 fires while moving backwards, later events never fire (doc inaccurate) | `state_machine.rs:418-419, 491-492` |
| F8 | LOW | Zero-dwell intermediate states fire events without ever being posed; transition frame's dt is consumed by the old state | `state_machine.rs:442-468` |
| F9 | LOW | Huge dt/speed product overflows `state_time` to ∞; Loop/PingPong frozen at frame 0 until re-entry | `state_machine.rs:483, 695-701` |
| F10 | LOW | `map_playback_time` Loop returns NaN for duration ≈ `f32::MAX` (pre-existing, preserved by extraction) | `clip.rs:193-198` |
| F11 | LOW | `with_initial_state(999)` silently clamps to the **last** state (vs `enter(99)` ignored) | `state_machine.rs:342-346, 428-431, 404-407` |
| F12 | LOW | `BlendMask`, `WrapMode`, `map_playback_time` not re-exported at crate root | `lib.rs:28-41` |
| F13 | LOW | Events crossed in one update fire in declaration, not chronological, order | `state_machine.rs:499-511, 659-660` |
| F14 | INFO | Negative/NaN/∞ dt sanitized to 0 but transitions and t=0 events still run (dt=0 ≠ frozen) | `state_machine.rs:687-693, 442-447` |
| F15 | INFO | No specificity precedence: wildcard `any` beats a specific transition on a priority tie if declared first | `state_machine.rs:8-11, 567-571` |
| F16 | INFO | Base layer's mask silently ignored (documented, but `with_mask` on layer 0 is a no-op trap) | `state_machine.rs:619-621, 674-675` |

## Detailed findings

### F1 — HIGH — Layer bone-count mismatch: silent drop/leak, `bone_count()` lies

`crates/animation/src/state_machine.rs:660-679` (doc at 660-661, compositing at
674-679); root cause `crates/animation/src/blend.rs:285-286`.

The doc promises "mismatched poses truncate to the shorter one while
blending". That is not what happens. `LayeredStateMachine::update` sets
`pose = layer_pose` wholesale for each upper layer (line 679), and
`BlendMask::apply` only touches `min(pose.len, reference.len)` bones
(`blend.rs:286`). So the output length becomes the **topmost layer's** bone
count, whatever the base was, and `bone_count()` (base layer's count,
lines 649-654) no longer matches the returned pose.

Evidence (probes):
- Base 3 bones (x=5,6,7), upper 1 bone, mask `filled(1, 0.0)` (fully masked
  out): output `len=1, xs=[5.0]` — base bones 1-2 **dropped**, although the
  mask asked for "keep base everywhere". `layered.bone_count()=3`.
- Base 1 bone (x=5), upper 3 bones (9,8,7), mask `filled(3, 0.0)` (fully
  masked out): output `len=3, xs=[5.0, 8.0, 7.0]` — bones 1-2 **leak at full
  upper weight despite mask 0**. `layered.bone_count()=1`.

This is silent pose corruption (or downstream skinning length mismatch) from a
plausible authoring error — layers built against different skeletons/counts.
There is no validation, no `debug_assert`, and no error return.

Recommended fix: enforce a uniform bone count. Cheapest correct semantics in
`update`: composite into a buffer sized to the base `bone_count` — for each
bone, if the layer pose has it, blend through the mask; if not, keep the
accumulated bone; ignore layer bones past the base count. Additionally
`debug_assert!` (or record a validation error) in `new`/`add_layer` when a
layer's `bone_count` differs from layer 0's. Since the API has no consumers
yet (grep: only tests inside `state_machine.rs`), changing `update` to a
validated constructor is also viable. Fix the doc sentence at 660-661 either way.

### F2 — MEDIUM — Wildcard self-transition livelocks the machine

`crates/animation/src/state_machine.rs:246-255` (`Transition::any`),
`551-559` (selection), `447-464` (reset + fade restart).

`from: None` matches every state including the target itself, and selection
has no `to != current` guard for wildcard transitions. With a persistent
condition (the normal case for a global interrupt, e.g. `hp <= 0` targeting
the death state), the transition re-fires every update:

Evidence (probes):
- `Transition::any(0)` (cut), state 0 = 1 s ramp, dt=0.25 ×4: every update
  `state_time=0, pose_x=0, events=["e0"]`; the 0.5 event **never** fires and
  the 0.0 event fires **every frame** (each frame is a fresh "entry").
- `Transition::any(0).with_duration(1.0)` with flag held, dt=0.1 ×6: pose
  frozen at `x=0.1`, `fade_progress` reads `0.0` after every update — the fade
  restarts before it can ever advance.

Note the explicit `Transition::new(0,0)` shows identical behaviour (probe
P2b); self re-entry resetting clock/events is the documented feature
(lines 18-20), so an author writing an explicit self-transition has opted in.
The trap is `any(...)`: a global interrupt targeting the state you're already
in is an easy accidental configuration, and there is no hint in the `any()`
doc (lines 246-255) that it self-restarts.

Recommended fix: in `select_transition`, skip wildcard transitions whose
`to == current` (keep explicit `Some(current)` self-transitions as the opt-in
restart), and document the persistent-condition restart behaviour on
`Transition::any`. Add regression tests: `any(current)` with held flag does
not reset `state_time`/refire t=0 events.

### F3 — MEDIUM — Missing/zero-duration clip fires all events instantly

`crates/animation/src/state_machine.rs:486-495`; sampling fallback at
`515-521`.

`collect_events` maps a missing clip (`map_or(0.0, …)`, line 490) and any
non-finite/≤0 duration to `progress = 1.0` (line 494). Every event with
`normalized_time ≤ 1.0` therefore fires on the first update (`dt=0`
suffices), even though `sample_state` maps such clips to time 0.

Evidence (probes):
- Zero-duration constant clip (the exact shape of the test helper
  `constant_clip`, line 718) with events at 0.0/0.5/1.0/1.5: `dt=0` fires
  `["e0","e50","e100"]`.
- Ghost state with clip index 99 (missing): `dt=0` fires
  `["g0","g50","g100"]` with an identity pose — a typo'd clip index both
  freezes the pose (correct degradation) and plays back its event timeline
  instantly (wrong).

Recommended fix: treat missing/invalid duration as `progress = 0.0` (matching
`map_playback_time`'s "map to 0" rule in `clip.rs:184-186`), so only t=0
events fire at entry; or suppress events entirely when the clip is missing.
Add tests for zero-duration and missing-clip event behaviour.

### F4 — MEDIUM — NaN parameter: flag-on, but no numeric comparison passes

`crates/animation/src/state_machine.rs:61-68` (`set`, unsanitised),
`76-86` (`get`/`flag`), `143-156` (`Condition::evaluate`).

`ParameterSet::set` stores NaN verbatim. `flag()` is `get(name) != 0.0`, and
`NaN != 0.0` is true. Meanwhile `Greater`/`Less` against NaN are both false,
and a NaN threshold makes both comparisons false forever.

Evidence (probe): with `x = NaN` —
`flag=true, Greater(x,0)=false, Less(x,0)=false, Greater(x,-1e9)=false,
NotFlag=false`; a machine transition guarded by `Condition::flag("x")`
**fires** on a NaN parameter. (`-0.0` behaves sanely: flag off, both strict
comparisons false. Missing-parameter semantics — reads as 0, lines 34-36 —
verified correct: `Greater(m,-1)=true, Less(m,1)=true, Greater(m,0)=false`.)

A NaN produced upstream (0/0 gameplay math) thus spuriously triggers flag
transitions while numeric transitions stall — the worst combination.

Recommended fix: sanitise in `set` (`NaN → 0.0`, i.e. "missing"), matching the
crate's general "NaN must not poison" posture (`blend.rs:70-76`,
`morph.rs:333-349`). Optionally also document/test the threshold-NaN case, or
sanitise thresholds in the `Condition` constructors.

### F5 — MEDIUM — Default upper-layer mask destroys unauthored base bones/morphs

`crates/animation/src/state_machine.rs:587-589` (`StateLayer::new` ⇒
`BlendMask::all`), `526-535` (`sample_state` fills unauthored bones with
identity), `crates/animation/src/blend.rs:12-17, 285-296`.

`Pose` carries no authored-bone flags (despite the stale module doc at
`blend.rs:3-5` mentioning them), so an upper layer's pose is a full pose with
identity where its clip authors nothing. With the default all-ones mask those
identity bones overwrite the base at weight 1.

Evidence (probes):
- Base bones x=5,6; upper clip authors only bone 1 (x=8); default mask ⇒
  output `xs=[0.0, 8.0]` — bone 0 replaced by identity.
- Base-only morph `BASEONLY=0.8`, upper morph `UPONLY=1.0`, default mask ⇒
  `BASEONLY` absent from the output (`contains=false`); `MorphWeights::
  apply_mask` (`morph.rs:317-328`) only re-adds reference-only targets when
  `w < 1.0`.

The hand-masked workflow (tests at `state_machine.rs:982-1022, 1230-1267`) is
correct, which mitigates this — but the default constructor invites the naive
"use" and silently corrupts the base.

Recommended fix: (short-term) document loudly on `StateLayer::new`/`new` that
an all-ones mask replaces the full pose including unauthored bones;
(long-term) track authored bones in `Pose` (as `blend.rs:3-5` already claims)
so layers can default unauthored bones to mask 0.

### F6 — LOW — Event `normalized_time` is never validated

`crates/animation/src/state_machine.rs:161-166` (doc says 0.0–1.0),
`212-216` (`with_event`, no check), `501` (`progress >= def.normalized_time`),
`491-492` (progress unclamped above).

Evidence (probe, 1 s loop stepped in 0.25 s): event at `-0.5` fires on the
very first `dt=0` update; events at `1.5` and `2.0` fire at t=1.5 s and
t=2.0 s (progress is unbounded, so >1 times are "valid" late events on Loop);
events at NaN and ∞ never fire (silent no-op, no warning). Also at exactly
`t=duration` on Loop, the 1.0 event fires in the same update whose pose has
already wrapped to frame 0 (probe P16).

Recommended fix: clamp `normalized_time` to `0..=1` in `StateEventDef::new`
(NaN → 0.0 or 1.0 — pick and document), or explicitly document that values
>1 are extended-range and <0 means "at entry". Add boundary tests.

### F7 — LOW — Negative speed: backwards events are wrong, doc is inaccurate

`crates/animation/src/state_machine.rs:418-419` ("events then only fire while
progress is advancing through their time"), `491-492`
(`progress = (state_time/duration).max(0.0)`), `477-484` (advance).

With speed −1 on Loop, `state_time` goes negative, progress is clamped to 0,
so the t=0 event fires on the first update while playing backwards *away*
from 0, and 0.5/1.0 events never fire even though the sampled pose passes
normalized 0.75 → 0.5 → 0.25 → 0 → 0.75…

Evidence (probe P12): updates give `time=-0.25 pose_x=0.75 events=["e0"]`,
then poses 0.5/0.25/0/0.75 with no events. With `Once` the pose just clamps
to 0 (sane). Note the pose itself is correct — Loop wraps negative times via
`clip.rs:197` — only events are affected.

Recommended fix: either implement crossing-based collection (track previous
raw progress; fire when the interval between previous and new progress
contains the event time, in either direction), or document "for negative
speeds only t=0 events fire" and fix line 418-419.

### F8 — LOW — Zero-dwell states fire events; transition frame's dt stays with the old state

`crates/animation/src/state_machine.rs:442-468` (advance → collect → sample →
blend → select, at most one transition), documented at `21-23`.

Two consequences of the single-pass update order:

1. A chain A→B (fade) →C (cut) with both conditions held: update 1 returns
   A's pose fading into B; update 2 (even at `dt=0`) collects B's t=0 event
   and cuts to C, returning C's pose — **B's pose is never returned by any
   update, but B's event fires** (probe P10: `u1 pose_x=10 events=["B:B0"]`).
   The returned events also describe the *previous* state while the returned
   pose (cut case) is the *new* state's — documented ordering, but easy for
   consumers to misattribute.
2. The `dt` that triggers a cut transition is consumed by the old state: a
   `dt=0.5` update into B returns B@0 with `state_time=0`, not B@0.5
   (probe P18). With a fade, the new state's clock similarly starts next
   update.

Recommended fix: document both behaviours explicitly in `StateMachine::
update`'s doc (currently only the "next update" sentence at lines 21-23,
which is in module docs). If stronger semantics are wanted, sub-step the
transition selection within the frame's dt (carry remainder into the new
state, re-collect events) — a bigger change; at minimum, tests pinning the
chain behaviour would prevent silent drift.

### F9 — LOW — `state_time` overflow permanently freezes Loop/PingPong

`crates/animation/src/state_machine.rs:483` (`state_time += dt * state_speed
* clip_speed`, unchecked), `695-701` (each speed sanitised individually, the
product/sum is not), `clip.rs:194-202` (infinite t ⇒ 0 for wrapping modes).

Evidence (probes): `dt=2e38` at speed 2 ⇒ `state_time=inf`, pose x=0 on that
and every subsequent update (Loop maps ∞→0 forever; adding finite dt to ∞
stays ∞). Finite-but-huge `dt=1e20` doesn't overflow but the `+0.016`
increments are below f32 ULP at that magnitude, so the pose is frozen at the
remainder. No panic and no NaN pose — `Once` degrades gracefully (clamps at
the end, probe P7d) — and `enter()`/any transition resets the damage.

Recommended fix: accumulate in f64, or wrap `state_time` in `advance` by the
effective period (duration for Loop, 2·duration for PingPong, clamp for
Once) once it exceeds a threshold, or guard the non-finite case by reducing
`delta` modulo the clip duration. Requires absurd inputs today; rated LOW.

### F10 — LOW — `map_playback_time` Loop overflows to NaN for huge durations (pre-existing)

`crates/animation/src/clip.rs:191-198`; promise at `110-112` ("always in
`0..=duration`") and `178-181`.

`((t % d) + d) % d` overflows when `d` is near `f32::MAX` and the remainder is
positive: `(t % d) + d` exceeds MAX ⇒ ∞, and `∞ % d = NaN`. The PingPong arm
already avoids this by computing in f64 (lines 203-210); Loop does not.

Evidence (probe fuzz, see "Verified passes"): 8 of 14490 grid points violate
the invariant, all `d=f32::MAX, Loop → NaN`, e.g.
`d=3.4028235e38 s=0.5 t=3.4028235e38 Loop -> NaN`. The existing sanitise test
(`clip.rs:353-379`) only checks the `0..=duration` invariant at duration 2.0.
This bug predates the extraction and is faithfully preserved by it (0
bit-mismatches vs the old implementation — below); downstream, tracks are
total for NaN times, so impact is a collapsed sample, not a panic. Durations
near `f32::MAX` seconds are unrealistic today, hence LOW.

Recommended fix: compute Loop in f64 like PingPong
(`(t as f64).rem_euclid(d as f64) as f32`) and add `d=f32::MAX` cases to
`map_time_sanitizes_non_finite_inputs`. Doc nuance worth fixing while there:
"infinite times map to the end for Once" (`clip.rs:180-181`) is preempted by
the NaN check when `time*speed` is NaN, e.g. `speed=∞ , time=0 ⇒ 0` and
`speed=0, time=∞ ⇒ 0` even for Once (probe P15c) — the NaN rule wins; say so.

### F11 — LOW — Invalid initial state clamps to the last state

`crates/animation/src/state_machine.rs:342-346`, `428-431`
(`self.initial.min(len-1)`), contrast `404-407` (`enter` ignores invalid).

Evidence (probe): `with_initial_state(999)` on a 2-state machine enters
state 1 ("b", pose x=3) on first update — a typo silently selects the *last*
state, whereas `enter(99)` is ignored (probe P14b confirms current stays
`None`, then first update enters the real initial). Related silent-degradation
policy (all verified non-panicking): transitions to invalid states are
skipped without blocking valid ones (good, probe P4); transitions *from*
invalid indices never match; clip channels for bones ≥ machine `bone_count`
are dropped (probe P14c: bone 2 on a 2-bone machine vanishes).

Recommended fix: clamp initial to 0, or document "clamps to the last state";
consider a `validate()`/first-update `debug_assert` reporting out-of-range
initial/from/to/clip indices and layer bone-count mismatches (cf. F1), since
today every authoring error in this API is silent.

### F12 — LOW — Missing crate-root re-exports

`crates/animation/src/lib.rs:28-41`.

`BlendMask`, `WrapMode` and `map_playback_time` are `pub` only via their
submodules. The probe crate initially failed to compile with
`E0432: unresolved import ow_animation::BlendMask` (must use
`ow_animation::blend::BlendMask`); `AnimState::wrap_mode` forces
`ow_animation::clip::WrapMode` on every user. All state-machine types are
root-exported, so the three types they expose in public signatures are
oddly absent.

Recommended fix: add `BlendMask` to the `blend` re-export (line 29) and
`WrapMode`, `map_playback_time` to the `clip` re-export (line 28).

### F13 — LOW — Same-update events fire in declaration, not chronological, order

`crates/animation/src/state_machine.rs:499-511` (iteration in declaration
order), `659-660` (layered doc: "within a layer in declaration order" —
so this is spec'd, but only documented for the layered wrapper).

Evidence (probe): events declared `late90(0.9), early10(0.1), mid50(0.5)`,
one `dt=1.0` update ⇒ `["late90","early10","mid50"]`. At small frame dt the
crossing updates are separate, so order is chronological in practice unless
two events fall in the same frame (events <1 frame apart, or hitch dt).
The existing test `events_keep_declaration_order` (lines 960-980) declares
events already in chronological order, so it doesn't pin the reverse case.

Recommended fix: decide the contract. If consumers expect timeline order,
stable-sort the collected events by `normalized_time` (and update the test);
otherwise document declaration order in `collect_events`/`update` docs too,
not just in `LayeredStateMachine::update`.

### F14 — INFO — Negative/NaN/∞ dt: time frozen, logic not frozen

`crates/animation/src/state_machine.rs:687-693`, `420-421`, `442-447`.

`sanitize_dt` maps bad dt to 0 (documented, line 417), but the rest of the
update still runs: t=0 events fire and transitions trigger. Probe: `dt=-1`,
`NaN`, and `∞` each produced `events=["e0"]` and a completed cut transition.
This matches the test-suite idiom of driving transitions with `dt=0`, so it
is intended — but "dt=0" must not be read as "paused". During a fade, bad dt
leaves progress untouched while selection still runs (probe P8b), which is
consistent.

Recommended fix: one doc sentence on `update`: "A zero (or sanitised) dt still
collects entry events and evaluates transitions."

### F15 — INFO — No specificity precedence for `any` vs specific transitions

`crates/animation/src/state_machine.rs:8-11, 221-222, 567-571`.

Selection is priority, then declaration order — correct as implemented
(the `>=` at line 569 indeed keeps the earlier declaration on ties; verified
by probes and the existing tests at lines 770-828). But there is no
specificity bonus: probe P3 shows `any(2)` declared first beats the specific
`0→1` at equal priority, and reversing declaration order flips the winner.
Higher priority on the specific one does win (sanity check passed).
A high-priority invalid target is correctly skipped without blocking valid
lower-priority transitions (probe P4).

Recommended fix: either document "specificity is not considered; use
priority" in the module doc, or add specificity as the tiebreak between
priority and declaration order. Documentation-only is sufficient.

### F16 — INFO — Base layer mask is silently ignored

`crates/animation/src/state_machine.rs:619-621, 674-675`; probe P13c:
single layer with `filled(1, 0.0)` mask still outputs the base pose
unchanged. This is documented ("The base layer's mask is not used"), but
`StateLayer::with_mask` (lines 597-600) accepts it without comment, so
`LayeredStateMachine::new(vec![layer0.with_mask(…)])` silently no-ops.

Recommended fix: note it on `with_mask`, or `debug_assert` when a mask is
applied to layer 0 at construction of the stack.

## Verified passes (no defect found)

- **`map_playback_time` extraction is bit-identical to the old
  `AnimationClip::map_time`.** Probe fuzzed 14,490 combinations
  (15 durations × 14 speeds × 23 times × 3 wrap modes, including NaN/±∞/±0,
  subnormals, `f32::MAX`, negative times/speeds) against a verbatim copy of
  the pre-`9fb6dfe` body: **0 bit mismatches**, and `clip.map_time` vs the
  free function: 0/1035 mismatches. The only invariant violations were the
  8 huge-duration Loop→NaN cases of F10, which the old code shares. Spot
  values: Loop `t=-0.5,d=2 → 1.5`; PingPong `→ 0.5`; Once `→ 0`;
  `speed=∞,t=1`: Once `→2`, Loop `→0`; `speed=-1,t=0.5`: Loop `1.5`,
  PingPong `0.5`, Once `0`.
- **Transition selection**: priority wins, declaration order breaks ties,
  conditions AND, invalid targets skipped, wildcard matches any state
  (existing tests lines 769-854, 1152-1174; probes P3/P4). Transitions fire
  during a fade against the *current* (destination) state only — a
  transition `from` the fade's source state does not fire (probe P5b),
  consistent with `current` flipping at switch time.
- **Cross-fade math**: degenerate durations (−1, NaN, ∞, 0) are all cuts,
  as documented (line 227; probe P6); tiny durations complete next update.
  Mid-fade interruption is continuous including when the interrupting
  update itself advances the old fade: snapshot at smoothstep(0.75)·10 =
  8.4375 exactly, next midpoint 14.21875, end 20 (probe P5, stronger than
  the existing `dt=0` interruption test at lines 1024-1074).
- **Events exactly once per entry** across loops, and re-entry via
  self-transition or `enter()` re-arms them (existing test lines 922-957;
  the only counter-examples found are the per-frame "entries" of F2 and the
  invalid-progress cases of F3/F6).
- **Layer masks**: weights 0/1/partial behave per spec for matched bone
  counts; a short `filled(1, 0.0)` mask extends its default to bones beyond
  the stored weights (probe P13e: base preserved on all 3 bones), and
  `BlendMask::all(1)` extends weight 1 — both as documented at
  `blend.rs:239-246`. Morph union under partial masks works
  (`morph.rs:301-329`). Layered events are tagged by layer index in layer
  order (existing test lines 1269-1298). A layerless stack returns an empty
  pose (test lines 1300-1307).
- **Robustness**: no panics anywhere in the probes — missing clips,
  invalid indices, duplicate bone channels (later wins, probe P14e),
  0-bone machines (morphs still sampled, events still fire, probe P14d),
  `enter(99)`, and empty machines all degrade to identity poses.
- **Speed composition**: state×clip speeds fold into `state_time` once and
  sampling uses speed 1 (lines 477-484, 522-524), matching
  `state_and_clip_speed_compose` (lines 1107-1125). One inconsistency to be
  aware of (covered by F9's area): clip speed ∞ freezes the machine
  (sanitised to 0, probe P12c) while `clip.map_time` with speed ∞ jumps to
  the end (Once) — the machine's documented choice (line 418), not a bug.

## Suggested test additions (for whoever fixes these)

- F1: mixed bone-count layered update asserting output length and masked
  bones in both directions.
- F2: `any(current)` held-condition regression (clock must keep advancing).
- F3: zero-duration and missing-clip states asserting no >0 events at dt=0.
- F4: NaN parameter matrix over `flag`/`Greater`/`Less`/`NotFlag`.
- F6: event times −0.5 / 1.5 / NaN / ∞ pinned to chosen semantics.
- F7: negative-speed event sequence.
- F10: `map_time` invariant at `duration=f32::MAX` for Loop.
- F13: reverse-declared events crossed in one update (order pinned either way).
