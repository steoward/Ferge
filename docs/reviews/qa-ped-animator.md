# Adversarial QA — Prologue ped animator (commit `c16e8c4`)

Scope: `prologue/src/skinned.rs` — `PedAnimator`, `ped_parameters*`,
`locomotion_machine`/`upper_machine`/`advance_layer`, `append_pose`,
`append_pose_retargeted_textured`, `append_state_machine*` (lines 848–939,
1145–1573, plus helpers they call). Consulted: `crates/animation/src/state_machine.rs`,
`blend.rs`, `clip.rs`, `retarget.rs`, `track.rs`, and the legacy callers in
`prologue/src/actors.rs`, `assets.rs`, `mission.rs`, `input.rs`.

Method: full read of the merged animator and its underlying
`StateMachine`/`BlendMask`/`retarget_pose` implementations; traced threshold,
fade, clock and mask paths frame-by-frame; `cargo test -p ferge-prologue --lib`
(**288 passed, 0 failed**) and the 8 ped-animator tests specifically (**8 passed**).
No source files modified. All findings below are code-traced; existing tests
pass because several paths are only exercised with synthetic clips or not at all
(see Coverage gaps).

Severity key: HIGH = silent pose corruption in plausible use; MEDIUM = wrong
behaviour in plausible authoring/wiring patterns; LOW = edge inputs,
authoring-error traps, or misleading dead parameters; INFO = context.

Headline context (**F14**): nothing in the game calls `PedAnimator` yet, so
everything below is latent — there is no shipped regression at HEAD, but the
API is not safe to wire as-is without fixing F1–F6.

## Findings summary

| # | Sev | Finding | Location |
|---|-----|---------|----------|
| F1 | HIGH | `from_clips` defaults the aim mask to **all bones** — aim overwrites legs/root authored by the aim clip | `skinned.rs:1276-1294` |
| F2 | MEDIUM | Unauthored-bone guard is a no-op for real GLB clips: `build_clip` authors every bone at bind, so `authored_bones` is all-true | `skinned.rs:1462-1472, 1679-1763` |
| F3 | MEDIUM | Hip-fire (`shooting` without `aiming`) runs the fire state invisibly; aim pose reveals mid-clip later; raw held trigger also poses through reload/cooldown | `skinned.rs:1167-1186, 1353-1355, 1556-1573` |
| F4 | MEDIUM | One global composite cross-fade for both layers: invisible upper-layer switches damp the whole body; interrupted/large-dt fades can step toward the wrong pose | `skinned.rs:1382-1395` |
| F5 | MEDIUM | Rebuilt-per-frame machines: per-layer `LAYER_FADE` never progresses, state events are dropped (and would double-fire if surfaced naively) | `skinned.rs:1482-1500`; `state_machine.rs:404-412, 442-464` |
| F6 | MEDIUM | Fallback bank: idle plays the walk cycle in place (roster has no idle clip); walk fallback is `clips[0]`, arbitrary; expected clip names undocumented | `skinned.rs:1199-1228, 1274-1278`; `assets.rs:314-322` |
| F7 | LOW | Wide speed oscillation (across both thresholds, every frame) restarts clocks/fades forever — pose smears/freeze instead of flapping visibly | `skinned.rs:1384-1387, 1496-1497, 1535-1547` |
| F8 | LOW | Exact-threshold behaviour is correct (strict comparisons) but untested; raw `ParameterSet` NaN/f∞ speed bypasses `ped_parameters` sanitisation and holds state forever | `skinned.rs:1167-1186, 1326`; `state_machine.rs:143-156` |
| F9 | LOW | Aim authored-guard indexes the *new* state on the switch frame while the pose still belongs to the old state | `skinned.rs:1362, 1488-1499`; `state_machine.rs:453-464` |
| F10 | LOW | `BoneMask::upper_body` misses GTA `SKEL_Spine*` naming (zero mask, aim silently dead); `with_upper_mask` does no length/default-weight validation | `skinned.rs:75-92, 1310-1314, 1451-1458` |
| F11 | LOW | `append_state_machine*` advances the animator for a full frame before the bone-count check fails — silent `false`, no assert | `skinned.rs:866-905, 917-939` |
| F12 | LOW | Aim easing `(dt*10).min(1)` snaps 0→1 in one frame at dt ≥ 0.1 s (hitch pop) | `skinned.rs:1354-1355` |
| F13 | LOW | Layer clocks accumulate unbounded (`f32` phase jitter after hours in one state); machines/state strings rebuilt + poses cloned every frame | `skinned.rs:1330-1340, 1397, 1489-1493` |
| F14 | INFO | No production caller: legacy `clip_for_actor`/`AnimState`/`retarget_actor` path still drives the ped; doc claim that the machine "replaces" it is aspirational | `skinned.rs:1575-1577`; `actors.rs:160-166, 224-278` |

## Detailed findings

### F1 — HIGH — Default aim mask is all bones (`from_clips`)

`prologue/src/skinned.rs:1276-1294`: `PedAnimator::from_clips` sets
`upper_mask: BlendMask::all(bone_count)` (weight 1.0 on every bone). The doc
comment says "use `with_upper_mask` to confine it", but the unsafe thing is the
default. With only the caller-visible constructor `from_clips`, once
`aim_weight` eases up, `update` lines 1363–1379 blends **every authored bone**
toward the aim/fire pose, including pelvis, thighs, calves and feet. Combined
with F2 (the authored guard can't save real clips), aiming while walking snaps
the legs to the aim clip's legs/bind pose for the whole aim duration.

Evidence: only `from_model` (1303–1308) confines the mask, via
`blend_mask_of(&model.upper_mask)`. Every synthetic test that asserts pose
correctness passes an explicit mask (`aim_layer_is_confined...` 2520–2523,
`aim_layer_leaves_unauthored...` 2556–2559); the tests that use the default
mask assert only state names (`aim_fire_state_tracks...` 2602–2617) or nothing.

Recommended fix: make the safe behaviour the default — `BlendMask::filled(bone_count, 0.0)`
in `from_clips` (aim invisible until explicitly confined), or take the mask as
a required `from_clips` argument and deprecate the unconstrained one. Keep
`from_model` as the confined convenience constructor. Add a pose-level test for
the default constructor.

### F2 — MEDIUM — Unauthored-bone guard does not fire for production clips

`prologue/src/skinned.rs:1460-1472` (`authored_bones`) marks a bone authored if
the clip has **any** channel for it, and lines 1259–1262/1358–1359 claim this
prevents flattening bones the aim clip "leaves at identity". That premise is
false for every clip in the real bank:

- `build_clip` (1679–1763) loops over **all** skeleton bones and unconditionally
  `clip.add_channel(bone_index, track)` (line 1763), seeding translation/
  rotation/scale with bind-pose constant tracks (1682–1684) that GLB channels
  then overwrite per component (1711–1759).
- So a GLB clip with no channel for a bone still has a channel — sampling it
  yields `bind_local`, not identity (machine `sample_state`,
  `state_machine.rs:526-531`, overwrites the identity pose with the track
  sample; constant tracks sample their bind key, `track.rs:376-378, 449-451`).
- `authored_bones` therefore returns all-true for every `from_glb` /
  `add_clip_from_glb` clip — i.e. the whole production bank cloned by
  `from_model` (1304). The guard only works for hand-built clips whose channels
  list is sparse, which is exactly what the tests construct
  (`constant_clip`, 2451–2463) — the unauthored test (2550–2568) passes
  vacuously for real data.
- It is per-bone, not per-component: a bone whose GLB channel animates only
  translation keeps a bind-constant rotation track, counts as "authored", and
  its rotation is overwritten with bind while aiming.

Impact today is limited because the Mixamo upper-body mask (F10 permitting)
zeroes the legs; within the mask, unauthored bones (e.g. head/fingers the stance
clip doesn't key) flatten to bind instead of keeping the locomotion pose. With
F1's default mask it corrupts the lower body too.

Recommended fix: record real authorship at build time. Options: (a) have
`build_clip` remember which bones/components the GLB actually channelled
(clip metadata); (b) compute authored in `from_model`, where the skeleton and
its `bind_local`s are known, by treating a track that samples to bind at all
times as unauthored (per component). `from_clips(clips, bone_count)` cannot do
(b) — it has no bind pose — which is itself a sign the API needs the skeleton.
At minimum, correct the comments at 1259–1262 and 1358–1359, which currently
assert identity semantics that real clips don't have.

### F3 — MEDIUM — Hip-fire is invisible; fire pose also ignores weapon state

Three plumbing facts combine badly:

1. `ped_parameters_from_input` (1184–1186) sets `aiming`/`shooting` independently
   from the held buttons.
2. The upper machine transitions aim→fire on `shooting` alone (1562–1566), so
   hip-firing enters the fire state and advances its clock.
3. The composite aim weight targets only `aiming` (1354–1355), so with no aim
   button the fire pose contributes nothing — and when the player then aims
   while still holding fire, the layer fades in revealing the fire clip
   **mid-playback** (its clock ran the whole time, both layers advance
   unconditionally at 1344–1351).

That contradicts the game's own semantics: `ActorState::Shoot` counts as aiming
in the legacy path (`actors.rs:167-172` aim target includes `Shoot`;
`clip_for_actor` 1580 same), and the mission sets `Shoot` whenever the trigger
is held and the weapon can fire, aim button or not (`mission.rs:973-979`).
`upper_state()` also reports `"fire"` while nothing is visible, which will
confuse telemetry/debug overlays.

Sub-issue: `shooting` is the raw held button, not a shot event. While the
trigger is held through a reload, a cooldown gap between semi-auto shots, or an
empty trigger, the ped stays in the `fire` pose (speed 1.35, line 1559).

Recommended fix: decide the design and encode it in `ped_parameters*`:
either aim target = `aiming || shooting` (matches legacy `Aim|Shoot`), or gate
the fire transition on `aiming` if fire is meant to be ADS-only — and say so in
the doc. If the fire pose should track actual shots, plumb the weapon's
fired/cooldown state instead of the raw button.

### F4 — MEDIUM — Global cross-fade dampens the unaffected layer; invisible switches still fade

The composite cross-fade (1382–1395) is whole-pose: any layer switch snapshots
`last_pose`, resets progress, and blends **all bones** from that snapshot for
`PED_FADE_DURATION` (0.2 s). Consequences:

- An aim↔fire switch pulls the legs back toward the snapshot legs for 0.2 s
  (gait smear / foot-skate), and a locomotion switch freezes the aiming arms
  toward their snapshot. The per-layer fade the `StateMachine` provides
  (`LAYER_FADE`, see F5) would confine this to the switching layer; the
  composite approach cannot.
- The trigger is unconditional (1384): a hip-fire press/release changes
  `upper_changed` even at `aim_weight == 0`, where the upper layer contributes
  nothing (1361). Every hip-fire toggle therefore injects a pointless
  whole-body 0.2 s damp into the walk cycle.
- Interruption: on re-switch the snapshot is correctly the last output
  (`last_pose`, 1385), but the pose being blended *toward* on the switch frame
  is the pure source-state sample at replay time (`advance_layer` returns the
  machine's pre-transition pose, `state_machine.rs:461-464`). A flip back
  mid-fade first steps a few percent *toward completion of the old fade*
  before heading to the new target — a velocity reversal hitch (bounded, not
  a pop: smoothstep(1/60/0.2) ≈ 2% of the gap per frame at 60 fps).
- Large dt: at dt ≥ 0.2 s (hitch), `fade_progress` clamps to 1.0 on the switch
  frame and the output is exactly the source/target sample at end-of-frame —
  a visible pop equal to however far the clip moved during the skipped time.
  Acceptable for a true hitch, but note there is no dt clamp in `update`
  (1327 only rejects non-finite/negative) and tests use dt = 1.0 freely.

Recommended fix: fade per layer (persist the machines, F5) or make the
composite fade mask-aware (blend only bones the switching layer can affect:
locomotion = all, aim = authored ∩ mask) and skip the upper-layer fade when
`aim_weight` is ~0. Add an interruption test with moving (non-constant) clips.

### F5 — MEDIUM — Rebuilt machines every frame: layer fades dead, events dropped/reset

`advance_layer` (1482–1500) reconstructs a fresh `StateMachine` per layer per
frame inside a throwaway `LayeredStateMachine`, calls `enter(playback.state)`
(1488), then `machine.update(playback.time + dt, params)` (1490).

- **Per-layer fades never run.** `enter` clears any fade
  (`state_machine.rs:408-411`), and the fade a transition creates (duration
  `LAYER_FADE` 0.12, lines 1515–1547, 1562–1571) lives only until the machine
  is dropped at the end of `PedAnimator::update`. On the switch frame the
  machine returns the source pose anyway (fade at progress 0,
  `state_machine.rs:453-464`), and from the next frame the new state is sampled
  fade-free. Effective fade behaviour is entirely the composite 0.2 s fade
  (F4); `LAYER_FADE` is a dead knob — tuning it changes nothing.
- **Events are silently dropped.** `advance_layer` keeps only `update.pose`
  (1490–1498); `update.events` is discarded. No ped state declares events
  today, so nothing is lost *yet* — but the architecture guarantees that
  adding one (e.g. footstep events on walk/run, the obvious use) breaks:
  `enter` resets `fired` to all-false each frame (state_machine.rs:410), and
  the replay update jumps `state_time` straight to the accumulated time
  (1490), so `collect_events` (state_machine.rs:486–513) would report the
  event **every frame** after its normalised time if a future maintainer
  naively surfaces `update.events`. Footstep sync would spam at 60 Hz.
- Clocks otherwise persist correctly via `LayerPlayback` (1240–1242): replay
  time accumulates raw dt and the machine re-scales by state/clip speed on
  each rebuild, so the fire state's 1.35× (1559) composes correctly
  (verified by trace: frame *n* in fire samples at 1.35·Σdt). Transition
  resets discard sub-frame overshoot (`playback.time = 0`, 1497) — correct to
  within one frame since transitions are evaluated at frame end.

Recommended fix: persist real machines in `PedAnimator` (e.g. own the clips
behind `Rc`/`Arc` or index into an owned bank the machines can borrow for
their lifetime via a self-referential-free redesign), which restores per-layer
fades and once-per-entry event semantics for free. Short of that: persist
`fired` flags and fade state in `LayerPlayback`, return events from
`advance_layer`, and either delete `LAYER_FADE` or wire it into the composite
fade. Document explicitly that events are unsupported until then.

### F6 — MEDIUM — Fallback chain degrades to marching in place / arbitrary clip

`PedClipSet::resolve` (1203–1228):

- `idle = michael_idle.or(walk)` (1216). The production roster
  (`assets.rs:314-322`) loads walk/sprint/combat/march/react/stance — **there
  is no idle clip in the bank**, so idle always resolves to the walk clip.
  Because `advance_layer` keeps feeding dt into the idle state's clock, a
  stationary ped plays the walk cycle in place at 1× (legs cycling, hips
  bobbing) whenever speed ≤ 0.1. (Legacy `clip_for_actor` has the same
  fallback at 1588 but its clock advances at `0.35 + speed·0.35`, `actors.rs:162`
  — slower; still marching.)
- `walk = michael_walk.or(first)` (1214): if the walk file is missing, walk
  plays `clips[0]` — caller order for `from_clips`, alphabetical for
  `from_model` (sorted at 1305, so `brad_march` if present, else whatever
  sorts first, possibly `michael_sprint` or `guard_react`). A react clip as
  the walk cycle is silent nonsense, not a graceful degrade.
- The expected names (`michael_walk`, `michael_sprint`, `michael_idle`,
  `trooper_stance`, `trevor_combat`) are hardcoded at 1214–1220 but not listed
  in `from_clips`' doc (1274–1278). A caller who names clips `walk`/`run`/
  `idle` gets every state bound to `clips[0]` (all states identical) with no
  warning. `clip_name_for_state` (1438–1448) is the only way to discover this.
- Empty bank is handled (1205–1213, indices all 0; sampling identity —
  verified, see Panic hunt), and the [walk]-only bank test passes
  (2620–2642). No [idle-only]/[sprint-only] bank is tested.

Recommended fix: ship/load an idle clip, or freeze the idle fallback
(state speed 0 / sample at t=0 when idle's clip is the walk fallback);
prefer `walk -> idle -> first` ordering for the walk fallback; document the
required names on `from_clips`/`from_model` and consider a debug assert or
`clip_name_for_state` audit at wiring time.

### F7 — LOW — Wide oscillation freezes the pose instead of flapping

Hysteresis bands (entry 0.2/exit 0.1, entry 4.5/exit 4.0) correctly absorb
in-band jitter (e.g. 0.15↔0.25 or 4.2↔4.6 never re-switch — traced through
1482–1500 + `Condition` strictness, F8). But speed jumping across **both**
thresholds every frame (0 ↔ 8 m/s via the direct priority transitions,
1535–1547) switches state every update: `playback.time` resets to 0 (1497)
and the composite fade restarts from `last_pose` (1384–1386), never
progressing past one frame's step. The ped smears around its snapshot/start
frames indefinitely. Same for aim↔fire toggling every frame (trigger spam):
the fire clip never advances beyond ~dt.

Physical speed is usually smooth (this path is latent, F14), so this is a
robustness gap rather than an expected user-visible bug. If wired, add a
min-dwell (e.g. 80–120 ms) per layer or low-pass the `speed` parameter where
it is produced, and add an alternating-speed test asserting the pose keeps
advancing instead of freezing.

### F8 — LOW — Threshold equality is stable (good) but unpinned; raw params bypass sanitisation

Verified by trace against `Condition::evaluate` (`state_machine.rs:145-152`,
strict `>`/`<`) and the transition table (1515–1547):

- speed **exactly** 0.2 from idle: no entry; from walk: no exit (0.2 ≮ 0.1).
- speed exactly 0.1: idle stays, walk stays. Exactly 4.5: walk stays, run
  stays. Exactly 4.0: run stays, walk stays.
  Every boundary value is a stable deadband for both neighbouring states —
  no equality flapping. The existing test only probes ±0.01 around thresholds
  (2480–2504); pin the exact values (0.1, 0.2, 4.0, 4.5 from both sides).

Plumbing asymmetry: `ped_parameters` sanitises (1169–1176: non-finite → 0,
negative → 0 — note +∞ maps to **idle**, while any huge finite speed maps to
run), and negative speed is correctly clamped there (untested; NaN is tested
at 2656–2657). But `PedAnimator::update` accepts any `ParameterSet`: a raw
NaN `speed` makes every `Greater`/`Less` comparison false, so the current
locomotion state holds forever (run stuck at NaN speed), and a missing
`speed` reads 0.0 (`ParameterSet::get`, state_machine.rs:76–81) forcing
walk/run → idle. Recommend sanitising `speed` inside `update` (replace
non-finite/negative with 0, clamp +∞ to a large finite) instead of relying on
callers using the helper, and add negative/±∞/raw-NaN tests.

### F9 — LOW — Switch-frame authored guard uses the wrong state's authored set

On an aim↔fire transition frame, `advance_layer` returns the **source**
state's pose (machine returns `blended` source pose, state_machine.rs:461–464)
but has already updated `playback.state` to the target (1496). The composite
loop then indexes `authored[self.upper.state]` (1362) — the **new** state's
set — against the old state's pose:

- bone authored by aim but not fire: skipped that frame (drops to locomotion
  instead of aiming pose for one frame);
- bone authored by fire but not aim: applied with the aim sample, which for a
  synthetic clip is identity — the bone flattens toward identity for that
  frame's raw pose.

The composite cross-fade bounds the visible error to one smoothed step
(~2% of the gap at 60 fps), so this is a logic wart, not a pop. Fix by having
`advance_layer` also return the state that produced the pose and indexing
`authored` with it for that frame.

### F10 — LOW — Upper-body mask detection is Mixamo-name-specific; no length validation

`BoneMask::upper_body` (75–83) finds the spine via
`name.to_ascii_lowercase().contains(":spine")`. That matches Mixamo
(`mixamorig:Spine`) but not GTA naming (`SKEL_Spine0` → `skel_spine0`, no
colon), so for a GTA-named skeleton it returns an all-zero mask.
`SkinnedModel::from_rage` builds exactly such a mask (550) — harmless today
(the GTA model carries no clips and `append_layered` on it returns false
anyway), but `PedAnimator::from_model` on any GTA-named rig would produce an
animator whose `aim_weight()` reaches 1.0 while the aim layer moves nothing —
silent dead feature. Conversely the intended Mixamo path works.

`with_upper_mask` (1310–1314) stores the mask unchecked. `blend_mask_of`
(1451–1458) is safe (`filled(len, 0.0)` default 0 beyond the stored weights),
but a caller-supplied `BlendMask::all(short)` carries default weight 1.0 for
bones beyond its length (`blend.rs:180-187, 241-246`), silently extending
full aim override past the intended mask; an over-long mask is silently
truncated by the zip at 1364–1369. No panic in any of these (weight lookup is
bounds-safe), just silent confinement failure.

Recommended fix: match spine naming for both families (e.g. contains `spine`
with a `SKEL_Spine0`-aware first-match, or reuse the humanoid canonical
identities from `retarget.rs`), and normalise/validate the mask in
`with_upper_mask` against `bone_count` with a zero default beyond stored
weights.

### F11 — LOW — `append_state_machine*` consumes the frame, then fails silently on mismatch

The wrappers call `animator.update(dt, params)` first (894, 937) and only then
discover a bone-count mismatch in `append_pose_retargeted_textured` /
`append_pose` (866–871, 917–919), returning `false`. The animator's clocks,
state and fade have already advanced for that frame with nothing rendered.
With a persistent mismatch (e.g. animator built from the ~300-bone GTA target
instead of the ~65-bone Mixamo source — easy wiring mistake given both
constructors exist), every frame silently does no work and the caller falls
back to procedural rendering with no signal. The doc at 878–879 states the
precondition but nothing enforces it.

Recommended fix: `debug_assert_eq!(animator.bone_count(), source.skeleton.len())`
in `append_state_machine_textured` (and validate before `update` in release
builds if the false path matters), plus document that each call consumes
exactly one animator step even on failure.

### F12 — LOW — Aim easing snaps at low frame rates

`aim_weight += (target - weight) * (dt * 10.0).min(1.0)` (1355, copied from
the legacy `actors.rs:172`). For dt ≥ 0.1 s the factor is 1.0: aim goes
0→1 (or 1→0) in a single frame — a visible snap-in from full walk swing to
full stance on any 100 ms hitch. The standard frame-rate-independent form
`1 - exp(-10·dt)` never quite reaches the target in finite dt and softens
hitch steps (still 63% at dt = 0.1). Low severity; fix opportunistically
alongside F3.

### F13 — LOW — Unbounded clocks and per-frame rebuild cost

- `playback.time` (1493) grows without bound while a state persists; the
  machine replays from 0 to `time + dt` each frame and `map_playback_time`
  takes `t % duration` in `f32` (`clip.rs:197`). After ~a day in one state
  (86400 s, ulp ≈ 7.8 ms) loop phase jitter reaches half a frame;
  `Once`-wrap clips clamp harmlessly. Wrap `playback.time` by the clip
  duration (accounting for state/clip speed) when the wrap mode is `Loop`,
  or persist machine `state_time` modulo duration.
- Each `update` builds two `StateMachine`s (state/transition `String`s,
  condition allocations, 1330–1340), clones the upper mask, clones the pose
  into `last_pose` and possibly `fade_from` (1385, 1397), and allocates
  `cross_fade` output. Trivial for one ped at 65 bones; wasteful if this is
  ever wired to every NPC. Persisting the machines (F5) fixes both.

### F14 — INFO — Feature is not wired anywhere

`grep` for `PedAnimator` / `append_state_machine*` / `append_pose*` across the
repo finds only definitions and tests inside `prologue/src/skinned.rs`. The
commit touched only that file. Live rendering still goes through
`Actor::tick` → `clip_for_actor` (strict thresholds, no hysteresis,
`skinned.rs:1578-1603`; `actors.rs:160-166`) → `AnimState` weights →
`AssetLibrary::retarget_actor` (`assets.rs:606-630`) or the additive
`append_layered` path (`actors.rs:247-273`). The comment at 1576–1577
("replaces this ad-hoc selection") describes intent, not current behaviour.
All findings above are therefore latent API defects to fix *before* wiring,
not regressions in the playable build.

## Panic hunt — verified safe

- **Empty clip bank**: `resolve` returns all-zero indices (1205–1213); states
  sample `clips.get(0) == None` → identity pose of `bone_count` bones
  (`state_machine.rs:519-521`). Tested (2634–2642) and passing. `bone_count = 0`
  traces clean (empty authored vecs, zip over 0 bones, `cross_fade` of empty
  poses). `clip_name_for_state` uses `clips.get` (1447). No panic.
- **Bone-count mismatch, animator side**: clips channelling bones ≥
  `bone_count` are skipped by the sampler (`state_machine.rs:528`) and by
  `authored_bones`' `get_mut` (1466). `locomotion_state()`/`upper_state()`
  use `.get()` (1421–1429). The unconditional `.expect()`s at 1345/1350 are
  unreachable — both layers are constructed immediately above (1330–1340).
- **`append_pose`**: length check against `scratch_locals` (917) precedes
  `copy_from_slice` (920) — mismatch returns `false`, no panic, no partial
  append (tested 2708–2714).
- **`append_pose_retargeted_textured`**: pose-vs-source check (866) precedes
  `retarget_pose`, whose `local_to_model` would otherwise index
  `skeleton.bones[i]` over the pose length (`skeleton.rs:235`); post-retarget
  length check (870) precedes the copy (873). Out-of-range mapping pairs are
  skipped inside `retarget_pose` (`retarget.rs:253-255`). A mapping/target
  skeleton with a parent index ≥ bone count would still panic in
  `retarget_pose` (268) / `local_to_model` (235) — but that is pre-existing
  behaviour shared with `append_retargeted_textured`, and both production
  skeletons are validated at load (`is_valid`, skinned.rs:370).
- **GPU/CPU equivalence**: `append_pose_retargeted_textured` (855–876) sets
  `scratch_locals` exactly like `retarget_locals` (788–819, same
  `root_motion_scale = 1.0`, line 812) and then shares the identical tail
  `append_local_textured` (943–974): GPU branch records the palette from
  `compute_pose` (987, 1006–1056), CPU branch skins via `append_from_locals`
  (957), including the same ground-clamp shift folded into the GPU model
  matrix (991–1004 vs 1130–1141). The tiny-model test (2697–2756) verifies
  CPU vertex displacement and GPU palette `bone_count`/`bone_start`, though
  with a single root bone — it cannot catch the known retarget semantic that
  non-root bones take the *target's* bind translations (`retarget.rs:247-248`,
  only rotations transfer), which is intended source→target behaviour, not
  an animator bug. Morphs are dropped by both paths (`retarget_pose` returns
  locals only; `append_pose` ignores `pose.morphs`) — parity with the legacy
  path, except aim-layer morphs specifically are lost in `PedAnimator`'s
  manual composite where `LayeredStateMachine::update` would have applied
  mask morph weights (`blend.rs:294-295`); cosmetic only for faceless assets.
- **Direct jumps**: idle↔run priority transitions (1536–1547) resolve
  threshold-skipping jumps in one update, winning over the walk transitions
  on priority (tested 2502–2504).
- **Parameters**: `ped_parameters` maps NaN/±∞→0 and negatives→0 (1169–1176,
  NaN tested at 2656); `dt` NaN/negative/∞ → 0 in `update` (1327), matching
  `sanitize_dt` downstream. `with_fade_duration` rejects negative/non-finite
  (1318). See F8/F12 for the remaining edges.

## Coverage gaps (tests to add before wiring)

1. Exact thresholds 0.1/0.2/4.0/4.5 from both neighbouring states (F8);
   negative, +∞, and raw-`ParameterSet` NaN speed (F8).
2. In-band oscillation sequences hold state; wide oscillation does not freeze
   the pose (F7).
3. Aim with real `build_clip` GLB clips: unauthored upper bones keep the
   locomotion pose (F2) — needs a clip with a genuinely unchannelled upper
   bone, which the synthetic `constant_clip` cannot express through
   `from_glb`.
4. Default-constructor aim confinement (F1); GTA-named skeleton upper mask (F10).
5. Hip-fire: `shooting && !aiming` pose/state/weight expectations (F3).
6. Fade interruption with *moving* clips, switch-back mid-fade, and a
   large-dt switch frame (F4) — current test (2571–2599) uses constant clips
   where source pose == previous pose, so it cannot observe F4/F9.
7. Banks: [idle only], [sprint only], generically-named clips, walk-missing
   with sprint present (F6).
8. Animator/source bone-count mismatch through both wrappers (F11);
   GPU-vs-CPU vertex equivalence for a multi-bone retargeted pose with
   ground clamp (extends the 1-bone tiny test, 2697–2756).
9. Events: none exist to test — add the moment F5 is addressed (footstep
   exactly-once-per-entry across the rebuilt-machine boundary).

## Bottom line

The threshold/hysteresis core (F8 trace, direct-jump priorities, in-band
stability) and the panic surface (empty bank, mismatches, GPU/CPU tail
sharing) are sound, and all 288 prologue lib tests pass. But do not wire
`PedAnimator` into the player render path until F1 (default mask), F2
(authored guard vs real clips), F3 (hip-fire semantics) and F6 (idle
fallback) are fixed, and preferably F5 (persist machines / events) is
resolved — each is a silent visual corruption in the exact wiring the API
invites. F14 means none of this affects the current playable build.
