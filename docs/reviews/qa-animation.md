# QA Review — Animation (morph / track / clip / blend / skeleton)

Scope: merged animation work at commit `ffc87cd`
(`crates/animation/src/{morph,track,clip,blend,skeleton}.rs`, plus the
comparator neighbour `crates/math/src/{vec,quat}.rs`). Read-only review;
no source files were modified. Scratch probes were built outside the repo
in `%TEMP%\qa-anim-probe` (path-depending on `ow-animation`/`ow-math`),
and `cargo test -p ow-animation` was run: **36 passed, 0 failed** — every
finding below is a case the merged test suite does not cover.

Severity key: **High** = wrong pose in a normal use case, or a panic on
plausible per-frame input. **Medium** = wrong pose/panic on edge-but-reachable
input, or a silent contract inconsistency. **Low** = corrupt/degenerate
input, presence/API cosmetics, or documentation gaps.

## Summary

| # | Finding | Severity | Location |
|---|---------|----------|----------|
| F1 | `apply_mask` inverts the weight for reference-only morph targets; not idempotent | **High** | `morph.rs:300-307` |
| F2 | `-NaN` sample time panics in `find_segment` (debug: subtract overflow; release: index `usize::MAX`) | **High** | `track.rs:53-68` |
| F3 | `map_time`: PingPong maps negative times to negative times; NaN/inf/`speed`/`duration` edges inconsistent or panicking | Medium | `clip.rs:112-131` |
| F4 | Duplicate key times resolve inconsistently by position *and* by construction path (`add` vs `with_keys`) | Medium | `track.rs:53-68, 123-129, 204-210` |
| F5 | Morph blend/additive saturate per-target while bone blend/additive extrapolate; non-finite factors collapse identical targets; bone-count truncation vs morph union | Medium | `morph.rs:263-283`, `blend.rs:41-58, 73-110` |
| F6 | `pose_additive` bone scale ignores `weight` entirely (pre-existing bone code; morph side is new) | Medium | `blend.rs:97-101` |
| F7 | `BlendMask` weights are not NaN-sanitised: bones poison with NaN while morphs silently no-op | Medium | `blend.rs:141-147, 182-205`; `morph.rs:292` |
| F8 | `BlendMask::apply`/`from_subtree` panic when mask size ≠ pose/skeleton size, despite a safe accessor default | Medium | `blend.rs:155, 178-180, 213-216` |
| F9 | Public `keys` fields bypass the sorted invariant; `duration()` then lies | Low | `track.rs:105, 180, 292, 354, 131-133` |
| F10 | Public clip fields (`duration`, `speed`, channels) bypass invariants; direct pushes freeze the clip at t=0 | Low | `clip.rs:44-54, 70-86, 114-115` |
| F11 | Viseme zero-weight targets are omitted (vs clip which keeps them); sequential `add` saturates intermediately; duplicate phoneme tracks double-count | Low | `track.rs:274-286`; `morph.rs:222-225` |
| F12 | Cubic NaN/±inf tangents poison segment *endpoints* (`0 * NaN`, `0 * inf`) | Low | `track.rs:72-80, 164-167` |
| F13 | A manually-emptied scale sub-track yields scale `ZERO` instead of identity `ONE` | Low | `track.rs:327-347, 441-447` |

Verified-correct areas are listed under "Passes" at the end.

---

## F1 — High: blend-mask morph fallback is inverted for reference-only targets

**Location:** `crates/animation/src/morph.rs:290-310`, specifically `300-307`.

```rust
for (name, reference_weight) in &reference.entries {
    if self.contains(name) { continue; }
    let w = weight_for(name).clamp(0.0, 1.0);
    if w < 1.0 {
        self.entries.push((name.clone(), sanitize_weight(reference_weight * w))); // :307
    }
}
```

The documented semantics (`morph.rs:285-289`, `blend.rs:207-212`) are "blend
toward `reference` by `1 - w`": `w = 0` → exactly reference, `w = 1` →
untouched. For a target present in both poses the first loop correctly
computes `r + (entry - r) * w`. For a target **only in the reference**, the
pose side is implicitly `0.0` (`MorphWeights::get`, `morph.rs:228-233`), so
the correct result is `r + (0 - r) * w = r * (1 - w)`. The code computes
`r * w` — the exact complement.

**Evidence** (pose `{BOTH:1.0, POSEONLY:1.0}`, reference `{BOTH:0.2, REFONLY:0.8}`):

| mask w | BOTH (correct) | REFONLY got | REFONLY correct `r(1-w)` |
|--------|---------------|-------------|--------------------------|
| 0.0 | 0.2 ✓ | **0.0** | 0.8 |
| 0.25 | 0.4 ✓ | **0.2** | 0.6 |
| 0.5 | 0.6 ✓ | 0.4 (coincidence) | 0.4 |
| 0.75 | 0.8 ✓ | **0.6** | 0.2 |
| 1.0 | 1.0 ✓ | absent (=0) ✓ weight-wise | 0 |

Through `BlendMask::filled(1, 0.0)` + `BlendMask::apply` the same bug bites
in the most common configuration: a fully-masked-out pose correctly copies
the reference bone position (9.0) but gets `REFONLY = 0.0` instead of `0.8`.
A facial reference pose (e.g. bind expression) authored only in the
reference silently vanishes precisely when the mask weight is 0.

Two aggravating properties:

* **Not idempotent.** Applying the w=0 mask twice flips REFONLY from `0.0`
  (first apply, missing-entry branch) to `0.8` (second apply, now an
  existing `0.0` entry takes the first-loop branch). Result depends on how
  many times the caller applied the mask.
* **Untested branch.** The only mask test (`blend.rs:272-295`) authors the
  identical target set in pose and reference, so the second loop never runs
  with a reference-only target at a non-0.5 weight.

Interaction with zero-presence (F11): a target omitted because a viseme
track sampled 0.0 takes this buggy branch, whereas an explicit `0.0` entry
takes the correct first-loop branch — presence changes the value, not
just `contains()`.

**Fix:** `sanitize_weight(reference_weight * (1.0 - w))` (or literally reuse
`r + (0.0 - r) * w`). Add tests: reference-only target at w ∈ {0, 0.25, 0.75},
default-weight path via `BlendMask`, and apply-twice idempotence.

---

## F2 — High: negative NaN time panics in keyframe lookup

**Location:** `crates/animation/src/track.rs:53-68`.

```rust
if time <= keys[0].time { return Some(0); }        // false for any NaN
if time >= keys[last].time { return Some(last); }  // false for any NaN
match keys.binary_search_by(|k| k.time.total_cmp(&time)) {
    Ok(i) => Some(i),
    Err(i) => Some(i - 1),                          // :66 underflows for -NaN
}
```

The guards use partial ordering (false for NaN), then `total_cmp` (where
`-NaN` sorts below everything) drives the search to `Err(0)`, and `i - 1`
underflows. This is reachable without exotic input: `AnimationClip::map_time`
with `Loop`/`PingPong` turns `+inf` into a **negative** NaN
(probe: mapped bits `0xffc00000`), so `clip.sample(f32::INFINITY, …)` panics
deep inside track sampling (`clip.rs:120-129` → `track.rs:66`).

**Evidence:**

* `ScalarTrack::sample(-NaN)` → panic. Debug: `attempt to subtract with overflow` (`track.rs:66`). Release: index out of bounds, `len 2, index 18446744073709551615` (`usize::MAX` via wrapping `i-1`, then `keys[i]` in `normalize_parameter`, `track.rs:97`).
* Same panic for `VectorTrack`, `QuaternionTrack`, `VisemeTrack`, and for a `Loop` clip sampled at `+inf` / `-inf`, at speed `inf` with t=0, and with `duration = inf` under Loop/PingPong.
* `+NaN` does *not* panic: `total_cmp` places it after all keys → `Err(len)` → last key. So the sign bit of a NaN decides crash-vs-last-frame — clearly unintended.
* Positive NaN reaching the tracks yields the **last** keyframe value (scalar 20 on a 0→20 track; morph 1.0), while `normalized_time` reports `NaN` (see F3).

**Fix:** handle NaN explicitly at the top of `find_segment`, e.g.
`if time.is_nan() { return Some(keys.len() - 1); }` to preserve the existing
+NaN behaviour uniformly, and/or `Err(i) => Some(i.saturating_sub(1))` as a
belt-and-braces guard so the function is total for all `f32` inputs
(including unsorted key arrays — F9). Add tests: all four track types ×
{+NaN, −NaN}, and `Loop`/`PingPong` clips at ±inf.

---

## F3 — Medium: `map_time` wrap arithmetic — PingPong fails for negative times; non-finite edges incoherent

**Location:** `crates/animation/src/clip.rs:112-131`.

(a) **PingPong negative times (wrong pose, silent).** `Loop` corrects
negatives with `((t % d) + d) % d` (`clip.rs:120`); `PingPong` uses a bare
`t % (2d)` (`clip.rs:122`) which keeps the sign of `t`. For duration 2:

| t | code `map_time` | `normalized_time` | correct ping-pong |
|---|-----------------|-------------------|-------------------|
| −0.5 | −0.5 | −0.25 | 0.5 |
| −1 | −1 | −0.5 | 1.0 |
| −2 | −2 | −1.0 | 2.0 |
| −3 | −3 | −1.5 | 1.0 |
| −5 | −1 | −0.5 | 1.0 |

Tracks clamp before-first to the first key, so the *pose* reads as "frozen
at first frame for all t < 0" instead of bouncing, and `normalized_time`
(`clip.rs:174-175`) leaves `[0, 1]`. Playback with negative speed or a
negative seek hits this directly (probe: `speed = -1`, PingPong, t=1 →
mapped −1, pose 0).

(b) **Non-finite handling is mode-dependent and partly panicking:**

* `+NaN` time or speed: mapped `NaN`, `normalized_time = NaN`, yet locals/morphs
  show the **last** frame (F2's +NaN path). Locals and `normalized_time`
  disagree about which frame was sampled. (Finite speed 0 gives t=0 →
  first frame, by contrast.)
* `+inf` time: `Once` correctly freezes at `d`; `Loop`/`PingPong` produce
  `−NaN` → panic in sampling (F2). `−inf`: `Once` → 0 ✓; others panic.
* `duration = NaN`: the guard `if d <= 0.0 return 0.0` (`clip.rs:114`) is
  false for NaN, so it falls through. `Once` then **panics** inside
  `f32::clamp` bounds validation (`clip.rs:119`): `min > max, or either was
  NaN. min = 0.0, max = NaN`. `Loop`/`PingPong` map to `NaN` but
  `normalized_time` reports `0` (`duration > 0.0` false at `clip.rs:174`)
  while locals show the last frame.
* `duration = +inf`: `Once` maps t→t with norm 0 (sane); `Loop`/`PingPong`
  → `−NaN` → panic.
* Huge finite times: `Loop` at `t = 2^24 + 1` (duration 2) maps to 0 — the
  phase beyond f32's 24-bit mantissa is unrepresentable before the call even
  starts (inherent to an `f32` time API; long-running playback that
  accumulates `t += dt` in f32 will quantise the same way). Overflow
  `time * speed → inf` is the reachable variant and lands in F2.

**Fix:** sanitise at `map_time` entry: treat `!(d > 0.0) || !d.is_finite()`
as the zero-duration case; compute the factor with a finite check
(`let t = time * self.speed;` if `!t.is_finite()`, define per-mode results:
`Once` → clamp manually (`inf→d`, `−inf→0`, `NaN→0` or `d`, documented),
`Loop`/`PingPong` → 0). Replace the PingPong modulo with
`let m = t.rem_euclid(2.0 * d); if m <= d { m } else { 2.0 * d - m }`,
mirroring Loop's negative handling. Add a table test over
{Once, Loop, PingPong} × {−5, −0.5, 0, 0.5, 2, 3, NaN, −NaN, ±inf} ×
{duration ∈ {0, 2, NaN, inf}} asserting no panic and
`normalized_time ∈ [0, 1]` whenever duration is finite and positive.

---

## F4 — Medium: duplicate key times resolve three different ways

**Location:** `find_segment` (`track.rs:53-68`), `add` (`track.rs:123-129`
and copies), `with_keys` sort (`track.rs:118-120` and copies),
`normalize_parameter` (`track.rs:93-100`).

With duplicate timestamps carrying different values, what `sample(t_exact)`
returns depends on where the duplicates sit and how they were inserted:

* **`with_keys`, duplicates at the start** `[0:10, 0:20, 0:30, 1:40]`:
  `sample(0) = 10` (first duplicate — the `time <= keys[0].time` guard
  returns segment 0), but `sample(0.001) = 30.01` (interpolating from the
  *last* duplicate). Left value and right limit disagree at the same time.
* **`with_keys`, duplicates in the interior** `[0:0, 1:10, 1:20, 1:30, 2:40]`:
  `sample(0.999) = 9.99` (approaching first duplicate 10), `sample(1.0) = 30`
  (binary search lands on a duplicate — observed: last in array; std does
  not guarantee *which* equal element `binary_search_by` returns),
  `sample(1.001) = 30.01`. Step mode jumps 0 → 30 at t=1, skipping 10/20.
* **`with_keys`, duplicates at the end:** `sample(1.0) = 30` (last duplicate,
  via the `time >= last` guard).
* **`add`, interior duplicates:** `add` inserts at the `Ok(i)` index of
  `binary_search_by` — *before* an arbitrary existing equal key — which
  rotates/reverses duplicate order. Adding values 10, 20, 30 at t=1 yields
  key order `[20, 30, 10]` and `sample(1.0) = 10` (the **first-added** key);
  adding 30, 20, 10 yields `[20, 10, 30]` and `sample(1.0) = 30` (again
  first-added). So `add` implements first-added-wins at exact times while
  `with_keys` (stable sort) implements last-in-input-wins — opposite
  conventions for the same track type. The just-below limit in both `add`
  cases approaches 20 (whichever duplicate sorted first), matching neither.
* **`−0.0` vs `+0.0` keys** are equal under `<=` but distinct under
  `total_cmp` sorting/search: keys `[−0:10, +0:20, 1:30]` sample `10` at
  both `−0` and `+0`, then interpolate from 20 — same start-of-track
  discontinuity.

Uniquely-timestamped keys are unaffected (see Passes). Duplicate timestamps
are a normal authoring artefact (step events, retarget baking), and frame
times landing exactly on keys are common, so the exact-time value matters.

**Fix:** pick one semantics and implement it in all three places. Recommended:
**last-authored wins**, by (1) inserting in `add` at the upper bound (first
index with `time > key.time`), (2) selecting the segment as the *last* key
with `time <= t` (`partition_point`) instead of `binary_search_by`'s
unspecified equal-element, with the before-first guard returning segment 0
only for `t < keys[0].time` (strict), and (3) documenting whether duplicates
are retained (left-limit then necessarily approaches the first duplicate —
a discontinuity) or de-duplicated at construction (recommended; removes
the spike entirely). Add tests for duplicates at start/middle/end via both
`add` and `with_keys`, for Linear and Step, at `t−ε`, `t`, `t+ε`.

---

## F5 — Medium: morph saturation vs bone extrapolation (blend & additive)

**Locations:** `MorphWeights::blend` (`morph.rs:263-274`) and `additive`
(`morph.rs:276-283`) route every result through `set` → `sanitize_weight`
(`morph.rs:213-220, 313-320`): clamped to `0..=1`, NaN→0. The bone side of
the same operations has no such policy: `Pose::blend` (`blend.rs:41-58`)
uses `Vec3::lerp` (`*self + (*other - *self) * t`, `math/vec.rs:117-119`)
and `Quat::slerp` (`math/quat.rs:62-97`, `theta = theta_0 * t`), both of
which extrapolate for `t ∉ [0,1]`; `pose_additive` (`blend.rs:73-110`)
adds translation and slerps rotation by the *unclamped* weight.

**Answer to "is clamping correct?"** For the final weight value, yes:
`MorphWeights` documents a `0..=1` invariant everywhere (`morph.rs:185-187`)
and `MorphSet` clamps again on application, so a saturated morph is
domain-correct. The defect is that the two halves of one `Pose` obey
different contracts for the same factor, and neither operation documents
its factor range:

| factor | morphs (A:0→1) | bone position (0→10), scale (1→3) |
|--------|----------------|-----------------------------------|
| t = −0.5 (`Pose::blend`) | frozen at `a` (A=0, saturation) | pos −5, **scale 0**, rotation extrapolated backwards |
| t = 2 | saturated (A=1, B=0) | pos 20, scale 5, rotation extrapolated past `b` |
| t = NaN | **all weights 0** (incl. targets identical on both sides) | pos/scale/quat all NaN |
| t = +inf | A=1, B=0, but identical target C=0.5 → **0** (`(b−a)*inf = 0*inf = NaN` → sanitised 0) | pos inf, rotation NaN |

So an overshoot/ease-out caller (t slightly >1, negative anticipation)
gets a body that overshoots with a face pinned at saturation; a NaN factor
zeroes the face while NaN-poisoning the skeleton; `inf` drops targets that
are *identical* in both poses. `cross_fade` (`blend.rs:114-118`) avoids
this by clamping `t` to `[0,1]` first — `pose_blend` does not, and the docs
state no range for either. Probe: at t=2, `cross_fade` gives pos 10 / morph 1
(consistent), `pose_blend` gives pos 20 / morph 1 (inconsistent).

Additive mirrors this: `pose_additive(w=2)` extrapolates bone position
(10→12) and doubles the rotation delta while morphs saturate at 1;
`w=−1` reverses bone rotation/position while morphs floor at 0
(A: 0.2→0; B: 0.9→0.3).

Also note the presence side-effect: `MorphWeights::blend` always emits the
union of both entry sets, so blending at t=0 still *contains* other-only
targets with weight 0 (and at t=1, self-only zeros; `b*t` with negative `t`
even produces `−0.0` entries). Weight-equivalent via `get()`, but
`contains()`/`len()`/`iter()` differ from the source pose, and presence
feeds the F1 branch selection.

And length semantics differ within `Pose::blend`: locals are `zip`-truncated
to the shorter pose while morphs union both sides (probe: 3-bone vs 1-bone
poses → 1 bone result, morphs `{A:0.5, B:0.5}`). `pose_additive` truncates
the same way. Silent skeleton mismatch is probably fine to document, but
currently documented nowhere.

**Fix:** make the factor policy explicit and uniform at the `Pose` level —
preferred: clamp the factor in `Pose::blend`/`pose_blend` and
`pose_additive` to `[0,1]` (matching `cross_fade` and the morph domain),
and in `MorphWeights::blend`/`additive` sanitise a non-finite factor before
multiplying (plus an `a == b` shortcut so identical targets survive any
finite factor). Document "missing target = 0, result is the union" and
"locals truncate to the shorter pose" on `Pose::blend`. If extrapolation is
an intended feature for bones, the alternative is to keep unclamped weights
internally and clamp only in `MorphSet::apply` — but then `MorphWeights`
must drop its documented `0..=1`-always invariant. Either way, add
cross-check tests asserting morph and bone agree at
t ∈ {−0.5, 0, 0.5, 1, 2, NaN, inf}.

---

## F6 — Medium (pre-existing bone comparator): `pose_additive` scale ignores weight

**Location:** `blend.rs:97-101`. (The morphs line calling the new
`MorphWeights::additive` is from this merge; the locals computation is
unchanged by `ffc87cd` — flagged because the merged test now asserts
"Zero weight is the identity overlay" (`blend.rs:309-313`) for morphs
only, while bones do not satisfy it.)

```rust
b.scale.x * d.scale.x.max(0.0001),   // no `weight` anywhere
```

**Evidence** (base scale 2, delta scale 3): resulting scale is 6.0 at
weight −2, −1, 0, 0.5, 1, 2, NaN and inf alike — while position/rotation
scale and NaN-propagate with the weight, and morphs behave correctly
(w=0 → base unchanged). At w=0 the "additive overlay" still multiplies
every bone's scale by the layer's scale.

**Fix:** scale the delta: `b.scale * (1.0 + (d.scale − 1.0) * weight)`
element-wise (with the existing `0.0001` floor applied to the resulting
factor), sanitise `weight` per F5, and assert bones at w ∈ {0, 0.5, 2}
in the additive test, not just morphs.

---

## F7 — Medium: `BlendMask` admits NaN weights; bones and morphs then diverge

**Locations:** constructors/setters clamp with `f32::clamp`, which
propagates NaN (`blend.rs:143-145` `filled`, `182-185` `set_weight`,
`197-199` `set_morph_weight`); `MorphWeights::apply_mask` re-clamps but
never sanitises (`morph.rs:292`), and its `w < 1.0` test is false for NaN.

**Evidence:**

* `BlendMask::filled(1, NaN)`: `morph_weight(unknown) = NaN`. On `apply`:
  bone position becomes `NaN` (`reference.lerp(pose, NaN)`, `blend.rs:220`),
  while morph `BOTH` stays at the pose value 1.0 (mask silently no-op).
  One mask, two failure modes in the same call.
* `set_morph_weight("X", NaN)`: `morph_weight("X") = NaN`; X untouched by
  `apply_mask`. Elsewhere in this merge NaN weights collapse to 0
  (`sanitize_weight`, `MorphSet::set_weight`); here NaN means "ignore",
  undocumented.
* `set_weight(bone, NaN)`: bone → NaN position; morphs unaffected
  (default morph weight 1.0).

**Fix:** one shared sanitiser for mask weights applied in `filled`,
`set_weight`, `set_morph_weight`, and `apply_mask` (which should reuse the
morph-side helper). Pick the NaN policy deliberately — recommended NaN→1.0
("invalid mask entry = no-op"), matching the existing out-of-range bone
default (`blend.rs:179`) and current morph behaviour, rather than NaN→0
("snap to reference") — and apply it identically to bones and morphs.

---

## F8 — Medium: mask/skeleton size mismatches panic, despite a safe accessor default

**Locations:** `BlendMask::apply` (`blend.rs:213-224`, indexing
`self.weights[i]` at `:216`), `weight` (`blend.rs:178-180`, returns `1.0`
out of range), `from_subtree` (`blend.rs:155`, `depths[bone]`).

**Evidence:**

* `BlendMask::all(1).apply(pose3, ref3)` → panic `index out of bounds: the
  len is 1 but the index is 1`, even though `weight(999)` happily returns
  1.0. `apply` bypasses its own accessor, so the documented-looking
  missing-bone default never applies. `all(0)` panics the same way before
  morphs (whose default would have been a clean no-op) are reached.
* `BlendMask::from_subtree(skeleton, 999, 0)` → panic `the len is 1 but
  the index is 999` at `depths[bone]`.
* Default asymmetry worth documenting/fixing together: for
  `filled(2, 0.0)`, `weight(999) = 1.0` (hard-coded) but
  `morph_weight(unknown) = 0.0` (the filled value); for `all`/`from_subtree`
  the morph default is 1.0 regardless of any bone falloff. So
  "missing" means three different things depending on channel and
  constructor. A longer mask than the pose works fine (no panic).

**Fix:** loop with `self.weight(i)` in `apply` (missing bone → 1.0,
untouched); consider storing a bone-default alongside
`default_morph_weight` so `filled(v)` means `v` for missing bones too.
Guard `from_subtree`: `bone >= skeleton.len()` → return an all-ones mask
(or assert with a clear message). Document the missing-target/missing-bone
defaults per constructor.

---

## F9 — Low: public `keys` allow unsorted tracks; `duration()` then returns a wrong time

**Locations:** `pub keys` on all track types (`track.rs:105, 180, 292,
354`); `duration()` returns the *last* key's time (`track.rs:131-133` and
copies); `find_segment` assumes ascending order.

`with_keys` (stable sort) and `add` (insertion) maintain order — verified.
But `keys` is public, so `track.keys.push(...)` silently breaks the
invariant the binary search depends on:

* Direct pushes `[2:20, 0:0, 1:10]`: `duration() = 1` (not 2), and samples
  are `20` for t ∈ [−1, 2], `10` at t=3 — segment 0 forever. Descending
  pushes `[2:20, 1:10, 0:0]`: `duration() = 0`, every sample `20`.
* Downstream, `AnimationClip::add_channel` derives clip duration from
  `track.duration()` (`clip.rs:71-76`), so a mis-sorted track also
  truncates the clip's wrap domain.

No panic in these probes, but the results are garbage with no signal.

**Fix:** encapsulate `keys` (private field + accessor) — the constructors
already sort/insert correctly. Short of that, document the sorted
precondition on the field, add a `debug_assert!` sortedness check in
`find_segment`, and make `duration()` use `max_by(total_cmp)` instead of
`last()`.

---

## F10 — Low: public clip fields bypass `duration`/`speed` invariants

**Location:** `clip.rs:44-54` (all fields public), `70-86` (`add_channel`/
`add_morph_channel` maintain `duration`), `114-115` (`d <= 0 → 0`).

`duration` is only maintained if channels are added through `add_*`.
Directly pushing to `channels`/`morph_channels`, or assigning
`clip.duration = 0.0` after adding, leaves `duration = 0`, and `map_time`
then returns 0 for every input: the clip samples frozen at its first frame
(probe: tracks spanning 0–2 s, `sample(1.0)` → position 0, jaw 0,
`normalized_time` 0). Negative durations behave the same. `speed` has no
sanitisation either (see F3 for NaN/inf speeds).

**Fix:** private fields with setters (`duration`: finite, ≥ 0; `speed`:
finite), or recompute/validate duration in `sample_into`. At minimum,
document that `add_channel`/`add_morph_channel` are the only supported
construction path.

---

## F11 — Low: viseme zero-target presence, sequential-add saturation, duplicate phonemes

**Locations:** `VisemeTrack::sample` (`track.rs:274-286`), `MorphWeights::add`
(`morph.rs:222-225`), `AnimationClip::sample_into` morph seeding (`clip.rs:157-160`).

* **Zero weights vanish from visemes but not from clips.** `VisemeTrack`
  skips tracks sampling exactly 0.0 (`track.rs:278-280`): a phoneme mapped
  to `AA_T` with weight 0 produces *no entry* (`get = 0`, `contains =
  false`). A clip morph channel sampling 0 *does* create the entry
  (`contains = true`, `len = 1`; probe with a zero-key morph track).
  Weight-equivalent through `get`/`blend`/`additive`, but `contains`/`len`/
  `iter` differ — and presence selects the apply-mask branch (F1), so a
  zero viseme outcome can receive the inverted reference pull.
* **Summation itself is correct for the reachable inputs.** Each phoneme
  contribution is a `MorphTrack::sample` result, already clamped to
  `[0,1]` and non-negative, so sequential-clamp in `add` equals
  sum-then-clamp: shared target 0.7 + 0.7 → 1.0 ✓ (existing test passes).
  Note the corollary: per-phoneme pre-clamping makes cancellation
  impossible — a raw −1.0 phoneme contributes 0, so `{A:−1 (→T), B:0.6
  (→T)}` yields 0.6 rather than `clamp(−0.4) = 0`. Defensible (each
  phoneme is a weight), but undocumented.
* **Sequential saturation is order-dependent in the general API:**
  `add −0.5` then `add +0.8` onto 0.3 gives 0.8, whereas sum-then-clamp
  would give 1.0. Fine for visemes (non-negative), surprising for direct
  `add` callers.
* **Duplicate phoneme tracks double-count:** `add_phoneme` appends, so the
  same phoneme key tracked twice contributes twice (0.4 + 0.4 = 0.8),
  unlike duplicate clip morph channels where the later channel wins
  (`clip.rs:158-160`, `set`). Documented as "summed", so arguably intended —
  but the asymmetry is worth a doc line.

**Fix:** in `VisemeTrack::sample`, create the target entry for mapped
phonemes even when the sampled weight is 0 (skip only unmapped phonemes);
document duplicate-phoneme summation vs clip later-wins; document that
`MorphWeights::add` saturates after every step.

---

## F12 — Low: cubic tangents poison their own endpoints

**Locations:** `hermite`/`hermite_vec3` (`track.rs:72-90`), cubic branches
(`track.rs:164-167, 342-345`).

At `t = 0` the Hermite basis coefficients for both tangents are 0, but
`0 * NaN = NaN` and `0 * inf = NaN`, so a non-finite tangent corrupts the
endpoint value it should not affect:

* Scalar cubic, first key out-tangent `NaN`: `sample(0) = NaN` (key value
  0), `sample(0.5) = NaN`; morph track collapses both to 0 — the endpoint
  weight is lost, not just the interior.
* Out-tangent `inf`: scalar `sample(0) = NaN`, `sample(0.5) = inf`;
  morph `sample(0) = 0`, `sample(0.5) = 1` (clamped). An exact interior
  key (next segment, finite tangents) samples correctly, so the damage is
  segment-local.

**Fix:** shortcut endpoints in the cubic branches (`t == 0 → a.value`,
`t == 1 → b.value` — note `normalize_parameter` already clamps `t` to
`[0,1]`, so this also speeds the common exact-key case), and/or sanitise
non-finite tangents to 0 when sampling.

---

## F13 — Low: empty scale sub-track collapses scale to zero

**Locations:** `VectorTrack::sample` empty case (`track.rs:328-331`,
returns `Vec3::ZERO`), `TransformTrack::sample` (`track.rs:441-447`).

Zero-key defaults are type-generic (scalar/morph 0, vector ZERO, quat
identity). `TransformTrack::new` compensates by installing a constant-ONE
scale track, so a fresh `TransformTrack` samples as identity ✓. But
replacing `.scale` with an empty `VectorTrack` (e.g. deserialising a track
with no scale keys) samples scale `(0,0,0)`, flattening the bone, where
identity scale `(1,1,1)` is the "unauthored" value everywhere else.

**Fix:** in `TransformTrack::sample`, treat an empty scale track as
`Vec3::ONE` (or an empty `VectorTrack` used as scale generally), and
document zero-key defaults per track type.

---

## Minor / ancillary notes

* **Root re-exports incomplete (pre-existing):** `BlendMask`,
  `ScalarTrack`, `WrapMode`, `ClipChannel` are not re-exported from
  `ow_animation` (`lib.rs:23-36`); users must import via submodules
  (`ow_animation::blend::BlendMask`, …). The merge added `MorphTrack`,
  `VisemeTrack`, `MorphWeights`, `local_to_model_into` to the root list
  but not the types they compose with.
* **`sample_into` does not return `normalized_time`.** `sample` recomputes
  `map_time` (`clip.rs:170-178`); allocation-free callers needing it must
  call the public `map_time` themselves. Fine, but worth a doc note since
  the two functions otherwise look interchangeable.
* **`local_to_model_into` with `locals.len() > skeleton.len()` panics**
  midway (`skeleton.rs:235`), leaving `out` partially filled; with
  `locals` shorter than the skeleton it silently returns a truncated
  result. Undocumented preconditions — see Passes for the valid-input
  behaviour, which is correct.

## Passes (verified correct)

* **Existing suite:** `cargo test -p ow-animation` → 36 passed.
* **Unique-key binary search:** random sweep (300 tracks, strictly
  increasing times via `with_keys`, 16,949 samples incl. every exact key)
  vs a naive reference — **0 mismatches**. Exact unique keys sample
  correctly under Linear/Step/Cubic; before-first holds the first value,
  after-last holds the last; `−0.0` times behave like `0.0` for unique
  keys. (Duplicate-time behaviour is F4; unsorted direct pushes are F9.)
* **MorphTrack cubic clamping:** raw Hermite 1.5 at the midpoint (repo
  tangents) → morph 1.0; raw −0.5 → 0.0; plateau is the expected domain
  saturation. Constants: NaN→0, +inf→1, −inf→0, 2→1, −1→0 all correct.
  ScalarTrack (correctly) does not clamp.
* **Viseme shared-target summation** for non-negative contributions:
  0.7 + 0.7 → 1.0, unmapped phonemes ignored, cubic overshoot clamped
  per-phoneme before summation. (Presence/duplicates: F11.)
* **`sample_into` ≡ `sample`:** sweep of 3 wrap modes × 18 times
  (−10²⁰…+10²⁰, ±inf, ±NaN, negatives) — **0 mismatches** in locals or
  morphs; 7 shared panics, all the F2 −NaN path (equivalence failures:
  none, unsurprising since `sample` delegates, `clip.rs:168`). Buffer
  contract verified: short buffer truncates, entries past `bone_count`
  untouched, `bone_count = 0` leaves the buffer alone, empty buffer still
  returns morphs, reuse across frames leaves no stale bone (zero-fill at
  `clip.rs:148-150` then channel overwrite, later channel wins).
* **`local_to_model_into` buffer reuse:** 200 random valid skeletons
  (1–20 bones, multiple roots, random parents-before-children, random
  locals) with stale-prefilled buffers (sizes 0–29) and shrink-reuse
  second calls — **all matched** `local_to_model` (which delegates to the
  `_into` version, `skeleton.rs:219-223`, so equivalence is structural).
  `clear()` (`skeleton.rs:232`) guarantees no stale entries; capacity is
  retained across calls (lens 1,3,2,3,1,3 → caps 4,4,4,4,4,4; empty reuse
  keeps cap 3). Panics occur only on invalid input: `locals > bones`
  (`skeleton.rs:235` index) and forward parents (`skeleton.rs:239`,
  `out[parent]` before push). Recommended: `debug_assert` on
  `skeleton.is_valid()` + length precondition, documented.
* **Zero-key tracks:** scalar 0, morph 0, vector ZERO, quat IDENTITY,
  `TransformTrack::new` → identity (scale ONE via constant track);
  clip with a zero-key morph track still emits its (zero) entry within
  `duration = 0`. (Manual empty scale: F13; NaN key *times* sort to the
  ends under `total_cmp` in `with_keys`, `duration()` becomes NaN, and a
  clip built from such a track keeps `duration = 0` via `f32::max`
  discarding NaN — frozen at t=0 rather than wrapping; covered by F3/F10
  sanitisation if desired.)
* **In-range morph blend/additive:** t/w ∈ [0,1] values match hand
  computation, missing targets blend from/to 0 as documented
  (`morph.rs:261-262`); `cross_fade` clamps its factor consistently
  (except NaN pass-through, F5).

## Suggested regression tests to add with fixes

1. `apply_mask` reference-only targets at w ∈ {0, 0.25, 0.75, 1}, via
   `MorphWeights` directly and via `BlendMask::filled(…, 0)`;
   apply-twice idempotence (F1).
2. All track types at ±NaN; clips (all wrap modes) at ±inf, NaN,
   duration ∈ {0, NaN, inf}, speed ∈ {0, −1, NaN, inf}; assert no panic +
   `normalized_time ∈ [0,1]` (F2, F3).
3. PingPong at negative times in all four quadrants (F3).
4. Duplicate keys at start/middle/end × {`add`, `with_keys`} ×
   {Linear, Step, Cubic} at t−ε/t/t+ε; −0/+0 keys (F4).
5. `Pose::blend`/`pose_additive` morph-vs-bone agreement at factors
   {−0.5, 0, 0.5, 1, 2, NaN, inf}; identical-pose blend at inf (F5, F6).
6. `BlendMask` with NaN in `filled`/`set_weight`/`set_morph_weight`;
   mask shorter/longer than pose; `from_subtree` out-of-range bone (F7, F8).
7. Cubic tracks with NaN/inf tangents at exact endpoints (F12);
   `TransformTrack` with empty scale sub-track (F13).
8. Viseme sample at weight exactly 0: entry presence (F11).
