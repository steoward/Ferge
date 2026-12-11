# Adversarial QA — Prologue camera effects (`813cad5`)

Scope reviewed:

- `prologue/src/camera.rs` (whole file, commit `813cad5`: trauma shake,
  cinematic rails, look-at blend, FOV kick), compared against
  `813cad5^:prologue/src/camera.rs`.
- Supporting code: `prologue/src/level.rs` (`CameraPath::sample`,
  `Level::camera_path`, built-in paths), `prologue/src/mission.rs` (live
  camera callers), `prologue/src/app.rs` (`view()` consumer, audio/LOD pose
  readers), `prologue/src/render.rs` (`CameraView` consumer),
  `crates/math/src/vec.rs` / `mat.rs` (normalize / look-at degenerates),
  `prologue/src/lib.rs:41` (`FIXED_DT`).
- No source files were modified. The only file written is this report.

## Method

- Baseline: `cargo test -p ferge-prologue --lib` — **288 passed, 0 failed**;
  `cargo test -p ferge-prologue --lib camera::` — **23 passed, 0 failed**.
  All findings below are therefore behaviour/coverage gaps in paths the
  shipped tests either do not assert on or mask with finite-only checks,
  not shipped-test failures.
- Code inspection and line-by-line traces of the new code paths against
  hostile/edge inputs (NaN/∞/negative/huge `dt`, trauma, speeds, targets;
  empty/single-key/unsorted/NaN-timestamp paths; public-field poking),
  plus pre-commit comparison via `git show 813cad5^:prologue/src/camera.rs`.
- No probe files were created in the repo; claims are traces, marked as such
  where they are not covered by a shipped test.

Severity: **Critical** = core invariant broken on plausible shipped inputs;
**High** = crash/hang/permanent poisoning on plausible API inputs;
**Medium** = wrong results on edge, extreme, or caller-contract-dependent
inputs; **Low** = robustness, misleading docs/API, mostly unreachable paths.
Findings in the rail/look-at API are marked *latent* where the shipped game
cannot reach them today (see QA-C08).

**Headline:** in the shipped loop (fixed `dt = 1/60`, finite poses from
physics/input, default `FovKick`) the merged code behaves: trauma clamps,
decays linearly and scales as `trauma²`; the hash noise is deterministic and
partition-independent at the endpoint; translation/rotation separation
preserves look length; FOV kick clamps to 30–100° under defaults; rail
endpoints/blends/loop/ease and look-at distance preservation pass their
tests. The defects are (a) a degenerate rail that locks the view forever,
(b) `view()` has no final sanitisation, so NaN can still poison the camera
permanently, (c) look-at ignores `enabled` and has no pitch clamp,
(d) NaN/unsorted path keys silently freeze or vanish the rail instead of
failing it, (e) loop seams and short rails pop, and (f) rails and look-at
are not wired into the game at all — mission cutscenes still bypass them.

## Findings summary

| ID | Severity | Area | One-line |
|----|----------|------|----------|
| QA-C01 | High (latent) | Rail degenerate path | Zero-span path with default duration ends with `active=false` but `weight=1.0`; `view()` ignores `active`, so the rail pose sticks forever until `stop_rail()` |
| QA-C02 | Medium | `view()` / shake | `shake_offset.translation` is never finite-checked in `view()` (yaw/pitch are); a NaN/∞ translation — or a NaN base `fov`/`pos` — leaks straight into `CameraView` |
| QA-C03 | High (latent, pre-existing) | Base pose poisoning | `apply_look` does not sanitise NaN deltas and follow/vehicle updates do not sanitise `feet`/`car_pos`/yaw; one NaN frame poisons `pivot`/`pos` permanently (lerp never recovers) |
| QA-C04 | Medium (latent) | Look-at enable | `LookAtBlend::blend` ignores `enabled`; `clear_look_at()` leaves `weight > 0` applying until the next `tick()`, and a NaN/∞ `rate` freezes the weight forever |
| QA-C05 | Medium (latent) | Look-at / rail blend direction | No pitch clamp in look-at and independent pos/look lerps in the rail blend can produce a vertical or zero view direction, which collapses the renderer's look-at matrix |
| QA-C06 | Medium (latent) | Rail path validation | NaN key components make the whole rail invisible while `update_rail` still returns `true`; NaN/unsorted timestamps silently freeze on the first/last key (via `CameraPath::sample`'s fall-through) |
| QA-C07 | Medium (latent) | Rail loop seam | Looping teleports from the last key to the first with no cross-fade or velocity continuity; built-in paths are not closed loops |
| QA-C08 | Medium | Integration | `play_rail`/`update_rail`/`set_look_at` have zero production callers; mission cutscenes still call `path.sample` + `update_cutscene` directly, `stop_rail()` hard-cuts, and restart does not clear rail/look-at/shake state |
| QA-C09 | Low | `pos` vs `view()` semantics | Rig `pos`/`look` are now shake/rail/look-at-free, but audio listener and actor LOD still read the rig pose while rendering reads `view()` — correct for shake, wrong for a future rail |
| QA-C10 | Low | FOV kick mode coupling | Aim base 56° silently assumes the default `aim_narrow = 8°`; follow/vehicle speed curves and caps changed vs pre-commit (documented in the semantics table) |
| QA-C11 | Low (latent) | Short rails | Blend windows are clamped to fit the duration, so a rail shorter than `blend_in + blend_out` never reaches full weight and hard-cuts at the end |
| QA-C12 | Low | Clocks / wrap | Shake clock wrap at 1024 s is a noise discontinuity; rail clock pins at `RAIL_MAX_TIME = 1e6`, freezing any (exotic) longer rail mid-path |
| QA-C13 | Low (latent) | Look-at antipode | A target exactly behind is a no-op while an epsilon off it rotates ~180° — a discontinuity at full weight |
| QA-C14 | Low (latent) | Rail easing | Global `Ease` is applied on top of `CameraPath::sample`'s per-segment smoothstep, so `Ease::Linear` still stops at every key |
| QA-C15 | Low (latent) | Rail identity | `play_rail`'s `path_name` is never matched against the path passed to `update_rail`; wrong/swapped paths play silently |
| QA-C16 | Low | FOV limits | Finite but absurd `min_fov`/`max_fov` (negative, ≥180°) are honoured verbatim and can reach the projection matrix |
| QA-C17 | Low | Determinism contract | Shake/look-at tick inside every gameplay update, so call count (not just timesteps) changes the result; `add_shake()` after an update lags one frame in `view()` |
| QA-C18 | Low | Shake vs collision | Shake translation is added in `view()` after the rig's obstacle clamp, so the rendered eye can be pushed up to ~0.26 units into geometry the clamp excluded |

## Findings

### QA-C01 — High (latent): degenerate rail sticks at full weight forever

- **Where:** `prologue/src/camera.rs:530-564` (degenerate branch),
  `prologue/src/camera.rs:777-792` (`view()` rail blend).
- **Evidence (trace):** with the default `duration = 0` ("use the path's key
  span", `camera.rs:465,519`) and a zero-span path (single key, or all keys
  with the same `t`), `span = 0` and `duration = 0`, so the `else` branch at
  `camera.rs:560-563` runs: `rail.active = false` — but the local `weight`
  was initialised to `1.0` at `camera.rs:531` and is never reset there. It
  is stored at `camera.rs:564`, the sample is stored at `camera.rs:578-580`,
  and `update_rail` returns `false`. `view()` (`camera.rs:777-792`) blends
  whenever `weight > 0` and **never checks `rail.active`**, so the single
  key's pose is applied at full weight indefinitely. Subsequent
  `update_rail` calls short-circuit at `camera.rs:506-508` without clearing
  the weight, so even a caller that keeps calling cannot recover; only
  `stop_rail()` (setting `rail = None`, `camera.rs:490-492`) releases the
  camera. The empty-path case right above (`camera.rs:509-513`) correctly
  zeroes the weight, and the natural non-looped end also zeroes it
  (`camera.rs:554-559`) — the degenerate branch is the inconsistent one.
  The shipped test masks this: `rail_zero_length_path_stays_finite`
  (`camera.rs:1191-1201`) uses exactly this trigger (single key, duration 0)
  but asserts only that the view is finite.
- **Recommended fix:** in the degenerate branch set `weight = 0.0` (or treat
  zero-span + zero-duration as finished-on-arrival like the empty path);
  additionally gate the blend in `view()` on `rail.active`. Add a regression
  test asserting `view()` equals the gameplay pose after a zero-span
  `update_rail`, and after a second `update_rail` call.

### QA-C02 — Medium: `view()` leaks non-finite shake translation and base fields

- **Where:** `prologue/src/camera.rs:796-797` (`view()`), contrasted with
  the guarded yaw/pitch at `camera.rs:813-826`; `camera.rs:776,801` (base
  `fov` passed through).
- **Evidence (trace):** `shaken_look` carefully ignores non-finite
  `shake_offset.yaw`/`pitch`, but `view()` adds `shake_offset.translation`
  to both eye and look with no finite check. `ShakeOffset` and all its
  fields are `pub` (`camera.rs:66-74`), and `CameraRig::shake_offset` is
  `pub` (`camera.rs:373`), so a NaN/∞ translation assigned by any caller (or
  a future code path) propagates verbatim into `CameraView.pos`/`look`. The
  internally generated offset is always finite (`apply_shake`,
  `camera.rs:761-769`, over the finite-range hash at `camera.rs:898-906`),
  which is why `hostile_shake_inputs_stay_finite` (`camera.rs:1037-1051`)
  passes — it only exercises the sanitised `add_shake`/`apply_shake` route,
  never a poked `shake_offset`. Same hole for the base pose: `view()` starts
  from `self.fov` unclamped (`camera.rs:776`), so a directly-assigned NaN
  `rig.fov` (pub field, `camera.rs:361`) yields a NaN `fov_deg` even though
  every `update_*` clamps it.
- **Recommended fix:** sanitise once at the `view()` boundary: ignore a
  non-finite `shake_offset.translation` (treat as zero, mirroring yaw/pitch),
  fall back to a non-finite `pos`/`look`/`fov` to the last finite values or
  the `CameraRig::default()` pose/`FovKick::clamp` output. Extend
  `hostile_shake_inputs_stay_finite` to poke `shake_offset` directly.

### QA-C03 — High (latent, pre-existing): one NaN frame permanently bricks the rig

- **Where:** `prologue/src/camera.rs:586-592` (`apply_look`, unchanged by
  `813cad5`), `camera.rs:621-668` (`update_follow`), `camera.rs:675-707`
  (`update_vehicle`); fed every frame from
  `prologue/src/mission.rs:551`.
- **Evidence (trace):** `apply_look` adds the deltas and calls
  `rem_euclid`/`clamp` without finite checks, so a single NaN `look_yaw`
  makes `yaw` NaN forever (NaN + finite stays NaN). `update_follow` then
  poisons `pivot` via lerp toward a NaN-derived target and `pos` via the
  follow smoothing (`camera.rs:624-626,656-662`); even if the caller later
  restores finite yaw/feet, `pivot`/`pos` remain NaN because
  `a + (b - a) * k` with `a = NaN` never recovers for `k < 1`
  (`crates/math/src/vec.rs:117-119`). The new cutscene guard
  (`camera.rs:717-728`) has the same non-recovery property for an
  already-poisoned `pos`/`look` (its `k` is `< 1` for sanitised `dt ≤ 1`).
  In the shipped game the sources are finite (mouse deltas are integers,
  gamepad sticks are normalised in `prologue/src/input.rs:90-95`, physics
  positions are finite), so this is latent — but `813cad5` added extensive
  hostile-input hardening everywhere *except* this entry point, and the
  commit's own claim is that hostile data "can never leak a NaN into the
  camera" (`camera.rs:125-127`, stated for `FovKick` but read as a rig-wide
  posture by the tests at `camera.rs:1323-1351`).
- **Recommended fix:** ignore non-finite deltas in `apply_look`; ignore a
  non-finite `feet`/`car_pos`/`subject_yaw`/`car_yaw` in follow/vehicle
  (keep the last pose, as `update_cutscene` now does per-component); and
  recover in `view()` per QA-C02 so a poisoned rig degrades to a default
  pose instead of a permanent NaN frame.

### QA-C04 — Medium (latent): look-at blend ignores `enabled`; NaN rate freezes weight

- **Where:** `prologue/src/camera.rs:224-232` (`blend`),
  `camera.rs:262-279` (`tick`), `camera.rs:446-460` (`set_look_at` /
  `clear_look_at`).
- **Evidence (trace):** `blend()` checks weight and finiteness but never
  `self.enabled`. The normal path works only because `tick()` (called from
  every `update_*`) eases the weight to 0 while disabled — so between
  `clear_look_at()` and the next gameplay update, `view()` still applies
  the stale weight at full strength; and any direct `weight = 1.0`
  assignment (as the shipped test itself does at `camera.rs:1318`, masked
  there only because the target is NaN) applies the blend while nominally
  disabled. Compounding: `tick()` maps a non-finite `rate` to `0.0`
  (`camera.rs:269`), giving `k = 0`, so with `rate = ∞/NaN` (pub field)
  the weight is frozen — combined with the above, a cleared look-at with a
  hostile rate sticks at its last weight forever.
- **Recommended fix:** return `look` early when `!self.enabled` in `blend()`;
  treat a non-finite `rate` as the default (8.0) rather than 0 in `tick()`;
  add a test with a finite target, `enabled = false`, `weight = 1.0`
  asserting no rotation.

### QA-C05 — Medium (latent): degenerate view direction collapses the projection

- **Where:** `prologue/src/camera.rs:244-258` (look-at rotation, no pitch
  clamp), `camera.rs:788-789` (rail pos/look lerps),
  `prologue/src/render.rs:636` (`Mat4::look_at` consumer),
  `crates/math/src/mat.rs:77-80`, `crates/math/src/vec.rs:96-103`.
- **Evidence (trace):** look-at rotates toward the target direction with no
  elevation limit (the rig's pitch clamp at `camera.rs:591` only applies to
  mouse look). A target directly overhead at full weight yields a look
  direction parallel to `Vec3::UP`; the renderer's
  `Mat4::look_at(pos, look, UP)` then computes `s = up × f = 0`, and
  `Vec3::normalize` returns the zero vector unchanged for zero length
  (`vec.rs:98-102`), collapsing the basis — the frame renders degenerate
  (zero-width view matrix) rather than NaN. The app's particle
  `camera_basis` already guards this case (`prologue/src/app.rs:1082-1084`)
  but the renderer does not. The rail blend has the same hole from the
  other side: lerping `pos` and `look` independently at the same weight
  (`camera.rs:788-789`) passes through `look == pos` whenever the rail look
  direction is roughly opposite the gameplay one at matched magnitude, and
  through near-vertical directions generally.
- **Recommended fix:** clamp the look-at result's elevation (e.g. keep the
  rotated direction within the rig's pitch envelope) or reject rotations
  that land within a few degrees of vertical; in `view()`, fall back to the
  pre-blend direction when the blended `look - pos` is near-zero or
  near-parallel to up. A guard inside `Mat4::look_at` would fix all callers.

### QA-C06 — Medium (latent): NaN/unsorted path keys freeze or vanish the rail

- **Where:** `prologue/src/camera.rs:509-519,530-575`,
  `prologue/src/level.rs:223-249` (`CameraPath::sample`).
- **Evidence (trace):** three distinct silent failures, all finite-safe but
  wrong: (1) A NaN/inf pos/look/fov component in any key makes every sample
  on the adjacent segments non-finite (lerp propagates the NaN,
  `level.rs:241-245`), so `update_rail` zeroes the weight and returns
  `active = true` (`camera.rs:570-575`) — the caller believes the rail is
  blending while `view()` shows gameplay for the entire playback. (2) A
  NaN first `t` makes `span = 0` (`camera.rs:514-518`), `sample_t = NaN`,
  and `path.sample(NaN)` falls through every comparison to return the
  **last** key (`level.rs:248`): the rail freezes on the final pose from
  frame one. A NaN *intermediate* `t` similarly replaces that whole segment
  region with the last key. (3) Unsorted timestamps (`last.t < first.t`)
  give `span = 0`; with an explicit `duration > 0` the rail then holds
  `first.t` for the full duration (`camera.rs:539`) — a frozen frame
  indistinguishable from an intentional hold. The shipped test
  `rail_nan_keys_do_not_poison_the_camera` (`camera.rs:1214-1233`) asserts
  only finiteness at one interior sample, so all three pass undetected.
- **Recommended fix:** validate at `play_rail`/`update_rail` entry: keys
  finite and `t` strictly increasing; on violation, end the rail explicitly
  (`active = false`, `weight = 0`, return `false`) instead of freezing or
  vanishing. Document that segment interpolation requires finite keys.

### QA-C07 — Medium (latent): loop seam is a hard teleport

- **Where:** `prologue/src/camera.rs:533-534,548-552`; built-in paths at
  `prologue/src/level.rs:1525-1551`.
- **Evidence:** when `looped`, `elapsed` wraps with `rem_euclid(duration)`
  and the fade-out is explicitly disabled (`camera.rs:548`), while
  `played` keeps growing so the fade-in is not re-applied either
  (`camera.rs:543-553`). The pose therefore jumps from the last key to the
  first on consecutive frames. None of the shipped paths is a closed loop
  (e.g. `cold_open` goes from `(-8.5, 3.6, -12)` to `(3.0, 1.9, 7.5)`,
  `level.rs:1528,1532`), so looping any of them teleports across the level.
  Even for a closed path, `Ease::In`/`Ease::Out` have discontinuous
  velocity at the seam (`camera.rs:307-308`).
- **Recommended fix:** either cross-fade across the seam over the existing
  `blend_out` window, or validate at play time that first ≈ last key pose
  for looped playback and refuse/warn otherwise. Document that looped
  rails require authored closed paths.

### QA-C08 — Medium: rails and look-at are not wired into the game

- **Where:** `prologue/src/camera.rs:471-492,501-583,446-460` (no callers);
  `prologue/src/mission.rs:658-662,816-820,939-944` (live cutscene path);
  `prologue/src/app.rs:443,453` (restart handling).
- **Evidence:** a repo-wide search finds `play_rail`, `update_rail`,
  `stop_rail`, `set_look_at` and `clear_look_at` only inside
  `camera.rs` and its own tests. The three mission cutscenes still sample
  paths directly and call `update_cutscene`, bypassing the rail layer the
  module docs describe as layer 3 (`camera.rs:13-17`). Consequences beyond
  dead code: `stop_rail()` (`camera.rs:490-492`) drops the rail instantly
  with no fade-out (the documented `blend_out` only runs at natural end),
  so a future caller cancelling mid-shot gets a hard cut to the gameplay
  pose; and checkpoint restart in `app.rs:443,453` only calls
  `set_mode(ThirdPerson)` — it does not stop a rail, clear a look-at, or
  zero trauma, so all three would leak across a restart once wired in.
- **Recommended fix:** either wire a rail into one mission cutscene (the
  natural candidate is `train_finale`, which already adds shake) and a
  look-at into an aim/reload beat, or document the API as library-only;
  make `stop_rail` fade via the existing weight mechanism; clear
  rail/look-at/shake in the restart path.

### QA-C09 — Low: `pos` vs `view()` consumer split

- **Where:** `prologue/src/camera.rs:772-803` (new `view()` composition),
  `prologue/src/app.rs:485` (render uses `view()`),
  `prologue/src/app.rs:675` (actor LOD viewer = `camera.pos`),
  `prologue/src/app.rs:869-870` (audio listener = rig pose).
- **Evidence:** pre-commit, `apply_shake` baked shake into `pos`/`look`, so
  every consumer saw the shaken pose. Post-commit the rig pose is clean and
  only `view()` is shaken/rail-blended/look-at-rotated — an intentional,
  documented improvement (`camera.rs:737-738`). For shake the split is
  harmless-to-beneficial (audio/LOD need not jitter). For a rail it is
  wrong: rendering would show the rail pose while skinned-actor LOD
  (`mission.rs:1406`, 60 m budget around the *gameplay* eye) and the audio
  listener stay at the gameplay eye, potentially culling/dimming exactly
  what the cinematic shot frames. `present()` also builds dynamic geometry
  from `camera.pos` *before* computing `view()` (`app.rs:483-485`).
- **Recommended fix:** when rails land (QA-C08), pass `view().pos` to
  `build_actors` and the audio listener, or document that rig-pose readers
  are gameplay-logic only. No change needed for shake alone.

### QA-C10 — Low: aim FOV silently coupled to default kick tuning

- **Where:** `prologue/src/camera.rs:600-604` (`set_mode(Aim)`),
  `camera.rs:110-120` (`FovKick::default`), `camera.rs:635-638,689-691`.
- **Evidence:** steady-state aim FOV is still 48° only because the new
  neutral base 56° minus the default `aim_narrow = 8°` equals the old
  pre-commit base of 48° (`git show 813cad5^` set `target_fov = 48.0` for
  Aim). Any caller who tunes `rig.fov_kick.aim_narrow` (a pub field)
  silently retunes the aim FOV, and nothing in `FovKick`'s docs states the
  coupling. No shipped test pins the end-to-end `set_mode(Aim)` → 48°
  result (the FOV tests use base 62° directly, `camera.rs:1067-1077`).
  Related tuning changes vs pre-commit, all reachable under defaults: on-foot
  speed widening cap rose from `min(speed·0.55, 7°)` to a smoothstepped
  14° (at sprint 8.2 m/s: ~+3.8° instead of +4.5°); vehicle widening changed
  from linear-capped to smoothstepped with the same 76° ceiling but lower
  mid-speed values; the `Vehicle` mode's `target_fov` field changed
  68° → 62° (it was previously ignored by `update_vehicle`, which hardcoded
  62° — output-equivalent, but the field's meaning changed).
- **Recommended fix:** derive the aim base in `set_mode` from the configured
  kick (`48.0 + rig.fov_kick.aim_narrow`, sanitised) or document the
  coupling on `FovKick`; add an end-to-end test pinning aim/vehicle FOV at
  rest and at speed under defaults.

### QA-C11 — Low (latent): rails shorter than the blends never arrive

- **Where:** `prologue/src/camera.rs:541-553` (blend clamp),
  `camera.rs:554-559` (forced end weight).
- **Evidence (trace):** `blend_in` is clamped to the duration and
  `blend_out` to what remains (`camera.rs:541-542`). With the defaults
  (0.6 s + 0.6 s) any non-looped rail under 1.2 s gets `blend_out = 0` and
  `blend_in = duration`: the weight smoothsteps up for the whole shot,
  reaching ~1.0 only at the final frame, which then forces `weight = 0`
  (`camera.rs:558`) — a hard cut at the end and a rail that never fully
  takes over. The shipped loop test uses a 0.5 s rail but looped, where
  fade-out is disabled, masking this (`camera.rs:1163-1167`).
- **Recommended fix:** scale both windows proportionally when they exceed
  the duration (preserving their ratio and leaving a full-weight plateau),
  or document a 1.2 s minimum for default blends and test a 0.5 s
  non-looped weight trajectory.

### QA-C12 — Low: clock wrap discontinuities and caps

- **Where:** `prologue/src/camera.rs:55-56,755` (shake wrap),
  `camera.rs:288-289,527-528` (rail cap).
- **Evidence:** the shake clock wraps at 1024 s via `rem_euclid`, keeping
  `t·freq ≤ 62 464` comfortably precise — but `hash_unit` is not periodic
  (`camera.rs:898-906`), so at the seam the noise jumps from interpolating
  hashes near `freq·1024` to hashes near 0: a one-frame pop of up to full
  amplitude (0.16 units / 0.03 rad per axis). Reachability is low:
  `shake_time` only advances while trauma is alive (`camera.rs:750-755`)
  and trauma decays in ≤0.625 s unless constantly retriggered, so 1024 s of
  *cumulative active shaking* is required. The rail clock pins both
  `elapsed` and `played` at `1e6` (`camera.rs:527-528`); at that magnitude
  f32 spacing is 0.0625 s, and an authored `duration > 1e6` would freeze
  mid-path forever (`elapsed` can never reach `duration`). Looped rails are
  unaffected because `elapsed` is reduced modulo duration every frame.
- **Recommended fix:** make the noise periodic across the wrap (hash the
  cell index modulo `freq·1024`, or cross-fade noise near the seam); treat
  `duration ≥ RAIL_MAX_TIME` as invalid at `play_rail` time. At minimum,
  correct the doc claim at `camera.rs:55` ("keeps float precision" — true,
  but precision was never the binding constraint; continuity is).

### QA-C13 — Low (latent): look-at antipode discontinuity

- **Where:** `prologue/src/camera.rs:250-257`.
- **Evidence (trace):** when the target is exactly behind the eye,
  `axis.length_squared() ≤ 1e-12` and the blend refuses to rotate at all
  (`camera.rs:251-254`, intentional per the comment). At weight 1.0 a
  target 179° off rotates fully onto the target, at exactly 180° nothing
  happens, and at 181° it rotates fully the other way — a hard discontinuity
  in an otherwise continuous API. Notably `shaken_look` already solves the
  analogous problem with a deterministic fallback axis
  (`camera.rs:820-824`); look-at does not reuse it.
- **Recommended fix:** fall back to a stable perpendicular axis (view-right
  or world `RIGHT`, as in `shaken_look`) and rotate by `π·weight` around
  it, so the antipode is continuous (direction chosen arbitrarily but
  deterministically). Add a test sweeping the target through the antipode.

### QA-C14 — Low (latent): rail easing is applied twice

- **Where:** `prologue/src/camera.rs:538-539` (global ease),
  `prologue/src/level.rs:238-245` (per-segment smoothstep in `sample`).
- **Evidence:** `update_rail` maps eased progress into path time, and
  `CameraPath::sample` then smoothsteps *within* each segment regardless of
  the chosen `Ease`. `Ease::Linear` therefore still decelerates to zero
  velocity at every key, and `Ease::Smooth` compounds two smoothsteps. The
  shipped `rail_ease_shapes_progress` test (`camera.rs:1173-1188`) passes
  because it compares against `sample` itself, encoding the double easing
  as expected. This is pre-existing `sample` behaviour inherited by the
  rail, but the rail's docs ("`ease` shapes normalized progress",
  `camera.rs:466-467`) do not mention it.
- **Recommended fix:** document the composition, or add a raw/linear sample
  mode for rails so `Ease::Linear` is truly linear between keys.

### QA-C15 — Low (latent): rail path name is never validated

- **Where:** `prologue/src/camera.rs:322-323,471-487,501`.
- **Evidence:** `play_rail` stores `path_name` as "informational" and
  `update_rail` never compares it with `path.name`. A caller who resolves
  the wrong path via `Level::camera_path` (`level.rs:489-491`, first match
  wins on duplicate names) or swaps paths mid-play (changing `first.t` /
  `last.t`, hence the span mapping at `camera.rs:514-539`) gets silent
  wrong playback with no error signal beyond the boolean return.
- **Recommended fix:** return `false` (and end the rail) when
  `path.name != rail.path_name` for non-empty names, or have `play_rail`
  take the `Level` and resolve the path itself so lookup cannot drift.

### QA-C16 — Low: finite-but-absurd FOV limits are honoured verbatim

- **Where:** `prologue/src/camera.rs:160-177` (`clamp`/`limits`),
  `prologue/src/render.rs:630-635` (perspective consumer).
- **Evidence:** NaN/∞ limits fall back to 30/100 and inverted ranges are
  swapped (both tested, `camera.rs:1091-1109`), but finite absurd values
  pass through: `min_fov = -90.0` or `max_fov = 270.0` produce negative or
  ≥180° FOVs that reach `Mat4::perspective` (negative tan flips the image;
  tan(90°) diverges). Defaults are sane, so this needs a hostile/buggy
  config, but the hardening posture of the rest of the type suggests
  bounding the limits themselves, not just non-finite ones.
- **Recommended fix:** clamp sanitised limits into a sane envelope
  (e.g. lo ∈ [1°, 179°], hi likewise, lo ≤ hi after clamping).

### QA-C17 — Low: determinism depends on call count, not only timesteps

- **Where:** `prologue/src/camera.rs:64-65` (claim), `camera.rs:670-671,
  709-710,731-732` (tick+shake inside every update),
  `camera.rs:750-755` (clock freeze at zero trauma),
  `prologue/src/app.rs:845-849` (events applied after the update).
- **Evidence:** the doc promises "replaying the same timesteps always
  produces the same shake" (`camera.rs:64-65`). In fact the shake clock
  only advances while trauma > 1e-4, so replay also requires identical
  `add_shake` timing/amounts (true of any real replay, but unstated), and
  calling any `update_*` twice in one frame decays trauma and advances the
  clock/look-at twice for the same `dt` — call-count sensitivity the
  documented protocol ("one gameplay update", `camera.rs:24-27`) forbids
  but nothing enforces. Conversely `add_shake` from events
  (`app.rs:832,846`, applied after `mission.update` at `app.rs:466`) is not
  sampled until the next update, so `view()` lags one frame behind a fresh
  explosion — cosmetic at 60 Hz. The endpoint-determinism core *is* sound:
  linear decay and hash noise (no libm trig in the noise path) make the
  sampled offset a pure function of cumulative active `dt` and trauma.
- **Recommended fix:** soften the doc claim to "same timesteps and trauma
  events", and consider sampling shake lazily in `view()` from
  `(shake_time, shake)` so `add_shake` is visible immediately. No code
  change required for the shipped single-update-per-frame caller.

### QA-C18 — Low: shake translation bypasses the obstacle clamp

- **Where:** `prologue/src/camera.rs:796-797` (`view()`),
  `camera.rs:646-653,697-703` (rig-side raycast clamp, pre-existing).
- **Evidence:** follow/vehicle updates carefully raycast-clamp the rig eye
  out of walls, but the rendered eye is `pos + shake_offset.translation`
  applied afterwards in `view()`, with up to ~0.26 units of combined-axis
  displacement at full trauma (`camera.rs:51-52,762-766` — the 0.16 figure
  is per-axis; the vector peak is `0.16·√(1+0.64+1) ≈ 0.26`). Near a wall
  the rendered camera can therefore sit inside geometry the clamp excluded.
  Pre-commit shake had the same property (offset added after the clamp in
  `apply_shake`), so this is inherited, not a regression — but the new
  layering makes it structurally invisible to the rig.
- **Recommended fix:** accept as a known cosmetic limit, or scale shake
  translation by the rig's clearance (`dist` from the raycast) — which
  requires threading level/clearance into `view()`; document either way.

## Semantics changes for existing callers (pre-commit → `813cad5`)

| Behaviour | Pre-commit | Now | Caller impact |
|-----------|------------|-----|---------------|
| Rig `pos`/`look` during shake | Shake baked into both fields each update | Rig pose clean; shake only in `view()` (`camera.rs:796-797`) | Audio/LOD readers (`app.rs:675,869-870`) no longer jitter — intended; see QA-C09 |
| Shake rotation | None (parallax from `look += off·0.55`) | Explicit yaw/pitch jitter ≤0.03/0.021 rad at full trauma (`camera.rs:767-768`) | Rendered framing moves slightly more; look length preserved |
| Trauma decay | Exponential `exp(-3.4·dt)`, long tail | Linear 1.6/s, zero at 0.625 s from full (`camera.rs:58,749`) | Shakes end sooner and more abruptly (deadzone pop is ~1e-8 amplitude, invisible) |
| `add_shake(negative)` | Reduced trauma (could go negative) | Ignored; trauma clamped 0..1 (`camera.rs:421-431`) | No in-repo caller passes negative; behaviour is now documented/tested |
| Aim steady FOV | 48° base + linear speed kick | 56° base − 8° kick = 48° under defaults (`camera.rs:603`) | Identical under defaults; coupled to kick tuning (QA-C10) |
| Vehicle FOV | `62° + min(|speed|·0.55, 14°)` linear | Same ceiling via smoothstep kick on a 62° base (`camera.rs:612,689`) | Lower widening at low/mid speeds |
| On-foot FOV | `target + min(speed·0.55, 7°)` | Smoothstep kick capped at 14° (`camera.rs:636`) | At in-game speeds (≤8.2 m/s) slightly less widening than before |
| Cutscene FOV | Any finite value accepted; NaN poisoned | Clamped to kick limits; NaN ignored (`camera.rs:725-729`) | Built-in paths (36–46°) unaffected; authored FOV outside 30–100° now clamps |
| Cutscene pose NaN | Poisoned rig permanently | Non-finite pos/look/fov components ignored individually | Improvement; stale pose held instead of NaN (but see QA-C03 recovery) |
| `dt` handling | Unbounded (huge `dt` snapped smoothing) | Clamped to [0, 1] s in all updates (`camera.rs:872-878`) | Shipped loop uses fixed 1/60 (`lib.rs:41`); only API/test callers affected |
| `view()` | Verbatim rig fields, pure | Rail blend → look-at → shake composition, still `&self` pure and idempotent for a given state | Existing render caller (`app.rs:485`) unchanged; new layers are opt-in by state |

## Verified good (evidence)

- Trauma clamp/decay/amplitude: `add_shake` saturates at 1, ignores
  ≤0/NaN/∞ (`camera.rs:421-431`); linear decay and the `trauma²` law are
  pinned by `trauma_decays_linearly_to_zero` and
  `shake_amplitude_is_trauma_squared` (half trauma → quarter offset,
  ratio 4.0 asserted). All pass.
- Deterministic noise: value noise over an integer hash
  (`camera.rs:885-906`) uses no libm functions, so replays are
  platform-stable; `shake_is_deterministic` asserts bit-equal offsets.
  Translation and rotation are sampled from independent seeds and applied
  as translate-both-points + rotate-about-eye, which is mathematically the
  rotation about the translated eye; look length is preserved
  (`shake_separates_translation_and_rotation`).
- Rail core: endpoints, mid-path interpolation, fade-in/out weights,
  looping elapsed wrap, and ease shaping all pass their tests
  (`rail_hits_endpoints_and_interpolates`, `rail_blends_in_and_out`,
  `rail_loops_until_stopped`, `rail_ease_shapes_progress`); the blend is
  over the *live* pose because gameplay updates keep running underneath
  (`camera.rs:788-790` lerps from current rig fields).
- Look-at: preserved look distance, half/full/zero weight geometry, and
  weight smoothing are correct and tested
  (`camera.rs:1237-1321`); NaN target is ignored via `set_look_at` +
  `blend` guards.
- FOV kick under defaults: monotonic speed widening saturating at
  `max_speed_kick`, aim narrowing eased by smoothstep, hard clamp to
  30–100°, NaN/inverted-config survival — all tested
  (`camera.rs:1056-1109`).
- `dt` sanitisation: every `update_*`, `update_rail`, `LookAtBlend::tick`
  and `apply_shake` clamp `dt` to [0, 1] s with non-finite → 0
  (`camera.rs:872-878`); `huge_and_nan_dt_keep_the_camera_finite` passes,
  including mixed cutscene/rail/shake abuse.
- No panics found in `camera.rs` on any traced hostile input; all failures
  above are wrong-but-finite results or permanent-poisoning modes, and the
  shipped game loop (fixed finite `dt`, finite poses, default kick, no rail
  or look-at callers) is unaffected by QA-C01/C04–C07/C11–C15.

## Recommended priority order

1. QA-C01 (one-line weight fix + `view()` active gate) and QA-C02/QA-C03
   (`view()` boundary sanitisation) — cheap, closes the permanent-poison
   and stuck-rail classes.
2. QA-C04/QA-C05/QA-C06 look-at and path-validation guards, with the
   finite-target/disabled and NaN-key visibility tests noted.
3. QA-C08 wiring decision (wire one rail + one look-at, or mark
   library-only) before QA-C07/C09/C11/C14/C15 become live concerns.
4. QA-C10–C18 as documentation/test polish.
