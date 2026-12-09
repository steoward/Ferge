# Adversarial QA — prologue weapons (`fbfedb9`)

Scope reviewed:

- `prologue/src/weapons.rs` (whole file, commit `fbfedb9`: 704 insertions,
  41 deletions, that file only).
- Supporting code read for delegation/integration: `prologue/src/collision.rs`
  (`raycast_level`, `ray_capsule`), `prologue/src/mission.rs` (only live
  shooter caller), `prologue/src/app.rs` + `prologue/src/lib.rs:41`
  (`FIXED_DT`), `prologue/src/actors.rs` (`Cop::damage`), pre-`fbfedb9`
  `weapons.rs` via `git show fbfedb9^:prologue/src/weapons.rs`.
- No source files were modified. The only file written is this report.

## Method

- Baseline: `cargo test -p ferge-prologue --lib` — **162 passed, 0 failed**;
  `cargo test -p ferge-prologue --lib weapons::` — **13 passed, 0 failed**.
  All findings below are therefore behaviour/coverage gaps, not shipped-test
  failures.
- Inline Python simulations mirroring the exact algorithms (f32 casts where
  the claim is float-sensitive): recoil spring at 30/60/120/240/1000 Hz vs the
  analytic damped-spring solution; fire-accumulator tick/fire interleavings at
  several frame rates and with hitch-sized `dt`; bloom decay partitions;
  `damage_at` hostile-value table; event-queue overflow trace; capsule-normal
  examples. Claims are marked analytic / simulated / code inspection.
- No probe files were created in the repo.

Severity: **Critical** = core invariant broken on plausible shipped inputs;
**High** = crash/hang/permanent poisoning on plausible API inputs;
**Medium** = wrong results on edge, extreme, or caller-contract-dependent
inputs; **Low** = robustness, misleading docs/API, mostly unreachable paths.

**Headline:** in the shipped loop (fixed `dt = 1/60`, finite unit directions,
closed `WeaponKind` specs) the merged code behaves: recoil is stable and
settles, bloom clamps and decays partition-independently, the accumulator is
exact over long bursts, hitscan picks the nearest live target and walls block
actors behind them, and `fire()`/`consume_shot()` signatures are preserved.
The defects are (a) a hang on non-finite/absurd `dt`, (b) recoil feel that is
only deterministic for one tick partitioning, (c) an accumulator that silently
discards time for `dt > fire_interval`, (d) semi/dry-fire/reload edge semantics
that drop or swallow shots, (e) no input validation at the pub free-function
boundary, and (f) the new spring/fire-mode/event features are not wired into
the mission at all — the game still uses the legacy random punch.

## Findings summary

| ID | Severity | Area | One-line |
|----|----------|------|----------|
| QA-W01 | High | Recoil/`Weapon::tick` `dt` | `dt = ∞` (or ≥ ~1e7 s) loops forever in `Recoil::tick`; huge finite `dt` takes ~dt·30 iterations |
| QA-W02 | Medium | Recoil integrator | Stable (no explosion) but peak is −29 % at 60 Hz and −58 % at 30 Hz vs analytic; result depends on tick partitioning, not just elapsed time |
| QA-W03 | Medium | Fire accumulator | Exact at fixed 60 Hz, but time is discarded when a tick's `dt > fire_interval` (12 shots instead of 32 over 3 s at 4 frames/s) |
| QA-W04 | Medium | Semi latch / dry-fire / reload | Press during cooldown/reload is latched away (semi never fires on reload completion while held); holding Auto through empty emits no DryFire and never auto-reloads; cooldown failures emit a misleading DryFire |
| QA-W05 | Medium | Integration (`mission.rs`) | Spring recoil, `try_fire` modes and the event queue are dead in the shipped game: mission uses `consume_shot` + legacy random `recoil()` + legacy `fire()` and never drains events |
| QA-W06 | Low | Hostile inputs (`fire`/`hitscan`/`damage_at`/`spread_dir`, pub fields) | No validation: non-unit/zero/NaN dir rescales range or yields spurious t=0 world hits; range ≤ 0/∞ → full damage; NaN damage propagates (and kills via `Cop::damage`); no panic found in `weapons.rs` itself |
| QA-W07 | Low | `capsule_normal` | Correct for ordinary surface hits; degenerate axis hits (origin inside capsule, radius ≤ 1e-4) fall back to `-dir`, which is the inward normal for exit hits |
| QA-W08 | Low | Event queue | Bounded 32 with silent drop-oldest (order retained); `Impact`/`ActorHit` are never queued by `Weapon`; `take_events` clearing itself is correct |
| QA-W09 | Low | Recoil settle/alternation details | `is_settled` ignores velocity; `kick` flips yaw sign even for zero/negative/NaN yaw; alternating velocity impulses largely cancel under Auto |
| QA-W10 | Low | Bloom first-shot claim | Decay is `dt`-partition independent and clamped, but "first shot = base accuracy" holds only from bloom exactly 0; residual bloom after a short pause still widens the next tap |
| QA-W11 | Low | Backward compatibility | Signatures/semantics of `fire()`/`consume_shot()` preserved; divergences: `fire()` has no falloff (vs `hitscan()`), bloom tuning changed vs pre-merge, actor==wall tie now goes to the wall |

---

### QA-W01 — High — `Recoil::tick` never terminates for `dt = ∞` or absurd finite `dt`

- **Where:** `prologue/src/weapons.rs:190-194` (`let mut left = dt.max(0.0);
  while left > 1e-6 { let step = left.min(MAX_STEP); left -= step; … }`),
  reached from `Weapon::tick` at `weapons.rs:369-377` before the reload step.
- **Evidence (code inspection + f32 simulation):**
  - `dt = f32::INFINITY`: `Inf.max(0.0) = Inf`, `step = 1/30`,
    `left -= step` stays `Inf` — the loop never ends. `Weapon::tick(∞)` hangs
    the whole mission loop.
  - `dt = 1e7`: in f32, `1e7 - 1/30` rounds back to `1e7` (ulp ≈ 1.0), so the
    subtraction makes no progress — also an infinite loop (simulated: stuck at
    iteration 0). `dt = 1e6` needs ~3e7 iterations (ulp 0.0625 decrements).
  - Ordinary large finite `dt` (10 s, 100 s) terminates in `dt/(1/30)` steps
    (300 / 3001 iterations simulated) — no explosion, just linear cost.
  - Negative `dt` is clamped to 0 (`dt.max(0.0)`) and `NaN` `dt` returns 0 from
    `f32::max`, so those two are safe; only non-finite/huge positive `dt` hangs.
- **Shipped-loop mitigation:** the app always passes `FIXED_DT = 1/60`
  (`prologue/src/lib.rs:41`, `prologue/src/app.rs:316`), so this is unreachable
  in-game today; it is live for any variable-`dt` caller, test harness, replay
  driver, or clock-discontinuity (`Instant` jump) path.
- **Recommended fix:** sanitize once at the top of both ticks:
  `let dt = if dt.is_finite() { dt.clamp(0.0, MAX_DT) } else { 0.0 }` with e.g.
  `MAX_DT = 0.25`, and/or restructure the loop as a counted loop over
  `ceil(dt / MAX_STEP)` steps instead of repeated f32 subtraction. Add tests:
  `tick(f32::INFINITY)`, `tick(f32::MAX)`, `tick(1e6)` return promptly.

### QA-W02 — Medium — Recoil spring: stable, but accuracy/determinism depend on tick partitioning

- **Where:** `prologue/src/weapons.rs:170-213` (`STIFFNESS = 170`,
  `DAMPING = 19`, `MAX_STEP = 1/30`, semi-implicit Euler at frame `dt`).
- **Stability (verified-correct):** semi-implicit Euler is stable here — the
  amplification-matrix eigenvalue modulus is ≈ 0.61 at `h = 1/30` and ≈ 0.83 at
  `h = 1/60` (analytic), so finite moderate `dt` cannot explode; sub-chunking
  into ≤ 1/30 s steps is what guarantees this. (Uncapped, `h = 0.1` would have
  modulus ≈ 2.04 and would explode — the cap is load-bearing.)
- **Accuracy (simulated, mirroring lines 196-202):** one rifle impulse
  (0.42 rad/s) — analytic peak pitch 0.01444 rad at t ≈ 0.084 s. The shipped
  integrator peaks at 0.00605 (−58 %) ticked at 30 Hz, 0.01026 (−29 %) at
  60 Hz, 0.01238 at 120 Hz, approaching analytic only near 1000 Hz. Position
  after 0.1 s: `1×0.1 s` tick (chunked to 1/30) → 0.00524, but `12×1/120` →
  0.01199 — a 2.3× difference for identical elapsed time and identical input.
  The 5 s full-auto burst peak likewise ranges 0.0125 (30 Hz) → 0.0261
  (240 Hz).
- **Determinism:** the shipped test (`weapons.rs:770-784`) only proves
  same-partition determinism. The docs' "deterministic spring-damper"
  (`weapons.rs:8`, `154-158`) is true per fixed tick sequence — which the
  shipped fixed-60 Hz loop provides — but feel silently changes with refresh
  rate, slow-motion ticking, or a variable-`dt` caller. `MAX_STEP` caps the
  step; it does not fix the step.
- **Settling (verified):** ω = √170 ≈ 13.0, ζ ≈ 0.73; a single kick crosses the
  snap thresholds at t ≈ 0.73 s (simulated) and the shipped test settles within
  240 ticks. No limit-cycle problem at sane `dt`.
- **Recommended fix:** integrate with a fixed small step (`h ≤ 1/240`) carried
  across ticks via a leftover-time accumulator, or use the exact analytic
  (exponential) solution for the underdamped spring per tick — both make the
  output partition-independent up to ≤ 1e-3 rad. Add a cross-partition test
  (same impulse, `dt ∈ {1/30, 1/60, 1/120}` chunkings, results within
  tolerance). Also note `tick(dt ≤ 1e-6)` integrates nothing and discards that
  time (line 192) — sub-microsecond ticking would freeze recoil entirely.

### QA-W03 — Medium — Fire-rate accumulator discards time whenever `dt > fire_interval`

- **Where:** `prologue/src/weapons.rs:374-375`
  (`fire_accum = fire_accum.min(interval) + dt`), `398`
  (`fire_accum = (fire_accum - interval).max(0.0)`), `415-425` (one shot per
  `try_fire` call), `355-359` (`can_fire` with 1e-6 epsilon).
- **Verified-correct (simulated):** with tick-then-fire once per frame at
  dt ≪ interval, cadence is exact: 104 shots in 10 s and 621 in 60 s for the
  rifle (initial ready shot + ⌊t/interval⌋) at 30/60/120/240 fps alike — the
  shipped 60 Hz loop and the shipped test (`weapons.rs:912-928`, dt = 1/120)
  are in this regime. The 1e-6 epsilon can gain at most 1e-6 s per shot
  (0.6 ms per rifle-minute; simulated) — negligible.
- **Defect (simulated):** the `min(interval)` cap at the *start of every tick*
  throws away any remainder ≥ interval left over from a previous shot. One
  shot can be spent per `try_fire` call, so a frame with `dt = 0.25 s` at rifle
  rate (interval 0.0968 s) banks 0.25 s, fires once, and the next tick caps
  the 0.15 s remainder away: 3 s simulated as 12 × 0.25 s frames yields
  **12 shots vs 32** for the same 3 s at 60 Hz; a single 3 s tick plus one
  `try_fire` yields 1 shot and a 3.0 s remainder that the next tick discards;
  a 0.5 s hitch inside 2.5 s of fire costs 3 shots (23 vs 26 expected).
  The comment at lines 371-373 ("the overshoot survives the shot … keeps
  sustained fire at the exact RPM") is only half true — it survives exactly
  one shot and one tick.
- **Reload interaction:** `fire_accum` keeps accumulating (and being capped)
  during reload (`weapons.rs:374-390`), so the weapon is instantly ready on
  reload completion — reasonable. But the same cap means the "at most one
  interval stored" rule is enforced only inside `tick`; a caller that ticks
  once with a huge `dt` and then loops `try_fire` *can* spend the whole banked
  credit in one frame (≈ 32 shots for 3 s) — the anti-burst intent is
  caller-dependent, not enforced.
- **Recommended fix:** pick and document one contract, then test it:
  (a) loop contract — callers must loop `try_fire` while `can_fire()` when
  `dt` may exceed the interval (Auto), and the tick-start cap is removed or
  applied only on the trigger-released path in `try_fire`; or
  (b) hard rate contract — at most one shot per tick is intended, `dt` must
  stay ≪ interval, and the comment/test expectation are corrected. Add
  large-`dt` tests (0.25 s frames, single 3 s tick) whichever is chosen.

### QA-W04 — Medium — Semi latch, DryFire and reload edge semantics drop/swallow shots

- **Where:** `prologue/src/weapons.rs:415-429` (`try_fire`), `247-248`
  (DryFire doc), `361-367` (`begin_reload`), `407-409` (auto-reload on empty).
- **Evidence (code inspection trace):**
  1. **Semi press during cooldown/reload is consumed and lost.** `try_fire`
     sets `trigger_latch = trigger` unconditionally (line 421) even when the
     shot fails. A semi press 50 ms before reload completes (or during the
     97 ms rifle cooldown) latches, emits DryFire, and holding the trigger
     through readiness then yields `pressed = false` forever — no shot until
     release + re-press. Auto resumes firing in the symmetric situation
     (line 419, `wants = trigger`), so the two modes differ here by accident
     of the latch, not by a stated design.
  2. **Holding Auto through the empty transition is silent and never
     reloads.** The last round fires from a press whose latch is already true;
     subsequent held frames call `consume_shot` → `None`, but DryFire requires
     `pressed` (line 426), so no click; and nothing in `try_fire` calls
     `begin_reload` on a failed attempt — if the magazine reached 0 without
     the `consume_shot` 1→0 transition (e.g. `in_magazine` set to 0 by a
     caller, reserve > 0), holding Auto forever neither fires, clicks, nor
     reloads. Only a fresh press clicks (once).
  3. **DryFire is emitted for cooldown failures**, contradicting its doc
     ("empty or reloading", line 248): any fresh press while the accumulator
     is short — magazine full, not reloading — plays a dry click.
  4. Latch accuracy depends on polling: a press+release entirely between two
     `try_fire` calls is invisible to Semi; the latch is never updated by
     `consume_shot`, so mixing the two APIs (as the mission does — QA-W05)
     leaves `trigger_latch` stale.
- **Recommended fix:** define the semantics explicitly: buffer a semi press
  until the weapon is ready (or document "presses during cooldown/reload are
  discarded" and keep the latch, but then don't emit DryFire for cooldown);
  emit DryFire once per held attempt when the *reason* is empty/reloading,
  including on the held-through-empty transition; call `begin_reload()` from
  the empty-attempt path when `reserve > 0`. Add tests: press-during-reload
  held through completion (both modes), run-dry while held, press during
  cooldown.

### QA-W05 — Medium — New weapon features are not wired into the shipped mission

- **Where:** `prologue/src/weapons.rs:154-231` (spring), `413-430` (modes),
  `233-251` + `474-479` (event queue), vs `prologue/src/mission.rs:548`
  (`weapon.tick(dt)` — the only new-API call the mission makes), `1207`
  (`consume_shot`), `1223` (legacy `fire`), `1225-1227` (legacy `recoil()` +
  random yaw).
- **Evidence (code inspection; grep over `prologue/src`):** `try_fire`,
  `recoil_offset`, `hitscan`, `Hit::event` and `take_events` have **no caller
  outside `weapons.rs` tests**. `try_player_shot` still kicks the camera with
  the pre-merge instantaneous `recoil()` scaled by bloom and a uniform-random
  yaw (`mission.rs:1225-1227`), so the spring's pitch recovery and alternating
  yaw (QA-W02/QA-W09) are invisible to players; the event queue fills with
  MuzzleFlash/Reload events nobody drains (bounded at 32 by QA-W08's policy,
  so harmless churn, but dead); and fire modes are bypassed —
  `update_shootout` calls `try_player_shot` every frame while `input.shoot`
  is held (`mission.rs:832-834`), so a Semi weapon would auto-fire if one were
  ever equipped (the mission hard-codes Rifle/Auto, `mission.rs:251,454`).
- **Recommended fix:** migrate `try_player_shot` to `try_fire` (mode-respecting),
  apply `recoil_offset()` to the camera rig instead of the random punch (or
  explicitly retire the spring), drain `take_events()` into `MissionEvent`s,
  and decide `fire()` vs `hitscan()` (QA-W11). Until then, the merge is
  API-compatible but feature-inert in game.

### QA-W06 — Low — No validation at the pub free-function boundary; hostile values propagate (but do not panic in `weapons.rs`)

- **Where:** `prologue/src/weapons.rs:102-144` (`WeaponSpec` all-pub fields,
  `damage_at`), `580-652` (`fire`, `hitscan`, `spread_dir`), `288-309`
  (pub `bloom`, `recoil`, `kind`, `mode`).
- **Containment (verified):** `Weapon` can only be built from the closed
  `WeaponKind` enum (`weapons.rs:316-336`), so zero magazine / infinite rpm /
  NaN spread in a hand-made `WeaponSpec` **cannot reach `Weapon`** today;
  `fire_interval` itself is guarded (`60.0 / rpm.max(1.0)`, NaN→60 s, ∞→0,
  line 130) but is unused by the free functions. The exposure is the pub free
  functions and pub fields.
- **Hostile-value behaviour (code inspection + `damage_at` table):**
  - `damage_at`: range ≤ 0 or ∞ ⇒ full damage at any distance (line 138
    `range <= start`); NaN range ⇒ NaN damage; NaN distance is masked to full
    damage by `.max(0.0)` (line 136). Negative/NaN/∞ `damage` and
    `headshot_mult` propagate into `Hit.damage`/`ShotOutcome.damage`
    (`fire` line 593, `hitscan` lines 624-625). Downstream, `Cop::damage`
    (`prologue/src/actors.rs:464`) turns NaN damage into health 0 → death, and
    negative damage into overhealing — a hostile spec is a kill/heal switch.
  - `range` in `fire` miss end (line 600): negative range shoots the tracer
    backwards, ∞/NaN produce non-finite end points.
  - Direction: `nearest_hit` (lines 523-560) assumes a unit `dir`. A dir of
    length L scales effective range and falloff distances by L (t is a param,
    not metres: rifle range becomes 140·L m, falloff start 56·L m). Zero/NaN
    dir: actors are never hit (`ray_capsule` discards NaN discriminants), but
    `raycast_level` can still return a t=0 world hit when the origin is inside
    a collider (`prologue/src/collision.rs:789-792` — comparisons with
    −∞/NaN pass vacuously), yielding a zero-distance `Hit` with a zero/NaN
    normal. Shipped callers pass normalized finite dirs (`spread_dir` output,
    `CameraRig::aim_dir` normalizes, `prologue/src/camera.rs:233`), so this is
    API robustness, not a live bug.
  - `spread_dir` (lines 640-652): negative/zero spread correctly returns
    `forward`; NaN/∞ spread produces a NaN direction (no panic:
    `Vec3::normalize` returns self for non-positive/NaN length,
    `crates/math/src/vec.rs:96-103`); zero forward returns zero dir.
  - Targets: negative radius behaves like |radius| in `ray_capsule` (r² terms,
    `collision.rs:822,849`) but shifts the segment in `capsule_normal`;
    height ≤ 0 collapses the capsule to a sphere at `feet + radius` while the
    headshot threshold `feet.y + height·0.86` drops to/below the feet, making
    nearly every hit a headshot (lines 547-548). No guards.
  - Pub fields: `Weapon.bloom = NaN` makes `current_spread` return the *cap*
    (clamp→NaN, then `NaN.min(cap) = cap`, lines 459-461); `Recoil::kick(∞)`
    poisons pitch/yaw to NaN permanently (lines 183-187, 196-202 — snap
    comparisons never fire, QA-W09); `kick` silently clamps negative impulses
    to 0 via `.max(0.0)`.
- **Panic audit (verified by inspection):** no `unwrap`/`expect`/`panic` in
  non-test `weapons.rs`; `in_magazine -= 1` (line 397) is guarded by
  `can_fire` (line 394); `damage_at`/`current_spread` clamps use constant
  bounds (lines 141, 459) so NaN self-values don't panic. The one latent panic
  is `point.y.clamp(bottom, top)` (line 567) if bounds were NaN — reachable
  only if `ray_capsule` returned `Some` for NaN geometry, which its NaN
  discriminant comparisons prevent; fragile coupling, worth a finite guard.
- **Recommended fix:** sanitize at the boundary: in `nearest_hit`/`fire`/
  `hitscan`, reject or normalize — non-finite or zero `dir` ⇒ miss;
  `spec.range` non-finite or ≤ 0 ⇒ miss/full-damage clamp in `damage_at`;
  non-finite damage terms ⇒ 0. In `spread_dir`, treat non-finite spread as 0.
  In `Recoil::kick`, ignore non-finite impulses. Prefer returning the
  sanitized miss over `debug_assert` (release builds are the hostile case).

### QA-W07 — Low — `capsule_normal` is correct on the surface, wrong for degenerate axis hits

- **Where:** `prologue/src/weapons.rs:562-574`.
- **Verified-correct (computed examples, r = 0.35, h = 1.8):** side hit →
  radial normal (1,0,0); top pole → (0,1,0); top-cap diagonal → normalized
  sphere normal; bottom pole → (0,−1,0). Clamping `point.y` to
  `[feet+r, feet+h−r]` (with `top` floored at `bottom`, line 566) handles
  `height < 2·radius` without panicking.
- **Defect:** when the hit point lies on the capsule axis (n ≈ 0) the fallback
  is `-dir` (line 572). That happens for point-blank shots whose origin is
  *inside* the capsule — `ray_capsule` then reports the exit surface
  (`collision.rs:831-841` t1 / caps), e.g. firing straight up from inside
  exits at the top pole on-axis, and the returned normal is `-dir` = pointing
  *down*, inward — blood/impact FX get a reversed normal. The same fallback
  fires for any legitimate surface hit when `radius ≤ 1e-4` (n.length() =
  radius under the threshold). `-dir` is also non-unit if `dir` is non-unit
  (QA-W06).
- **Recommended fix:** derive the fallback from which end of the axis the
  point is past: `point.y > top ⇒ Vec3::UP`, `point.y < bottom ⇒ DOWN`, else
  horizontal radial (`point − axis` with y zeroed, or `-dir` only as last
  resort). Threshold should scale with radius, not an absolute 1e-4.

### QA-W08 — Low — Event queue: bounded drop-oldest is silent; impact events are never queued

- **Where:** `prologue/src/weapons.rs:306,312-314,464-479`, `233-251`,
  `266-285`.
- **Verified-correct:** FIFO order is preserved (drop-oldest, lines 475-478);
  `take_events` (lines 470-472, `std::mem::take`) genuinely clears the queue —
  a second call returns empty (also covered by shipped tests, lines 950-974);
  ordering within a shot is MuzzleFlash before ReloadStarted (lines 406-409),
  and ReloadFinished precedes any post-reload MuzzleFlash under the
  tick-then-fire frame order.
- **Defects:**
  1. Overflow is silent: 40 pushes into the 32-cap queue drop the first 8
     (simulated) with no counter, flag, or coalescing. At rifle rate, 32
     MuzzleFlashes accumulate in ≈ 3.1 s, so a consumer that drains less often
     than that loses `ReloadFinished` (and everything else) without a trace.
     `Vec::remove(0)` is O(n) per push once full — trivial at n = 32, but the
     policy itself is the issue.
  2. The queue never contains the interesting events: `Weapon` only pushes
     MuzzleFlash/DryFire/ReloadStarted/ReloadFinished. `Impact`/`ActorHit`
     exist only as the standalone `Hit::event()` conversion (lines 272-285);
     `hitscan()` does not queue them (and does not book `shots_hit` — the
     caller must, cf. `mission.rs:1234` for legacy `fire`). The module doc
     ("turns shots and impacts into a small enum the mission and FX layer can
     consume", lines 12-13) overpromises the integration.
- **Recommended fix:** add a `events_dropped: u32` counter (pub getter) or
  coalesce consecutive MuzzleFlashes; document the drain-per-frame contract;
  either push impact events from a `Weapon::hitscan` method or correct the
  module doc to say impacts are available via `Hit::event()` only.

### QA-W09 — Low — Recoil settle check and alternating-kick details

- **Where:** `prologue/src/weapons.rs:183-187` (`kick`), `204-218` (snap +
  `is_settled`).
- **Evidence (code inspection + simulated burst):**
  1. `is_settled` (lines 216-218) tests position == 0 only, never velocity.
     In normal flow the snap (lines 205-212) zeroes both together, so this is
     honest — but `pitch`/`yaw` are pub: setting `recoil.pitch = 0.0` mid-flight
     makes `is_settled()` true while `pitch_vel` is large. Check velocities too.
  2. `kick` flips `swing` *before* clamping the impulse (lines 184-186):
     `kick(p, 0.0)`, `kick(p, -1.0)` (clamped to 0) and `kick(p, f32::NAN)`
     (clamped to 0 by `max`) all consume/advance the alternation without
     applying any yaw — the deterministic pattern desyncs for any caller that
     kicks with a zero-yaw impulse (e.g. a dry-fire click feedback kick).
  3. Alternation is in velocity space with period ≈ 0.70 s vs rifle interval
     0.097 s: successive kicks largely cancel. Simulated 5 s rifle burst at
     60 Hz peaks at yaw 0.0034 rad vs pitch 0.0202 rad, despite a yaw/pitch
     impulse ratio of 1/3 — under Auto the horizontal pattern is nearly
     invisible, while spaced single shots alternate visibly. This matches the
     documented design (`weapons.rs:157-158`) but is worth a deliberate feel
     check; if a cumulative climb pattern like GTA's is wanted, alternate a
     displacement offset instead of velocity.
  4. Snap thresholds (pos < 1e-5, vel < 1e-4, lines 205-212) can zero the
     spring at an oscillation extremum with pos ≈ 9e-6 rad — 0.0005°, negligible.
- **Recommended fix:** `is_settled` ⇒ positions *and* velocities zero (or below
  the snap thresholds); only flip `swing` when the applied yaw impulse is
  non-zero; confirm the velocity-space cancellation is the intended feel.

### QA-W10 — Low — Bloom: clamp/decay verified; "first shot = base accuracy" only from exactly zero bloom

- **Where:** `prologue/src/weapons.rs:369-377` (decay in `tick`),
  `392-411` (sample-then-grow in `consume_shot`), `456-462`
  (`current_spread`), module doc lines 10-11.
- **Verified-correct (simulated + shipped tests):** decay is linear in elapsed
  time and partition-independent (1.0 s of decay from bloom 1.0 → 0.20 whether
  ticked as 10×0.1 or 60×1/60, rifle/kind rates 0.7-0.8/s); growth is clamped
  `min(1.0)` per shot (line 402), decay floored at 0 (line 376),
  `current_spread` re-clamps bloom and caps at `base × max_bloom_mult`
  (lines 459-461; the `.min` is redundant for finite bloom ∈ [0,1] — it only
  bites for the NaN-bloom case in QA-W06). Negative `dt` cannot *grow* bloom
  (clamped to 0 at line 370, unlike the pre-merge `bloom - dt*1.4`).
- **Residual-bloom behaviour:** spread is sampled *before* the current shot's
  bloom is added (lines 399-402), so a shot from bloom ≡ 0 is exactly base —
  but there is no reset/threshold: after one rifle shot (+0.12 bloom) and a
  0.075 s pause, residual bloom is 0.06 and the next tap is +9.6 % spread
  (aim 0.00493 vs base 0.00450); after one full interval it's still +6.8 %.
  Bloom reaches exactly 0 only when a tick's decay ≥ residual (line 376), so
  "the first shot keeps full base accuracy" (lines 10-11) is true only for the
  first shot out of a fully settled weapon — the code comment at lines
  399-400 says this correctly; the module doc does not. Decay also requires
  the caller to `tick` before firing (the mission does, `mission.rs:548`);
  `consume_shot` alone never decays.
- **Recommended fix:** fix the doc wording ("first shot from zero bloom"), or
  if a tap-after-pause reset is the design intent, snap bloom to 0 below a
  small epsilon (e.g. < 0.01) in `tick`, mirroring the recoil snap.

### QA-W11 — Low — Backward compatibility of `fire()` / `consume_shot()`: preserved, with three divergences

- **Preserved (verified against pre-`fbfedb9` source):**
  - `consume_shot(aiming) -> Option<f32>` signature, fire-gating, magazine
    decrement, spread-sampled-before-bloom-growth, auto-reload on the 1→0
    transition with reserve > 0, and immediate first shot (pre-merge
    `cooldown = 0`; now `fire_accum` initialized to one interval, line 322)
    all match. `recoil()` (lines 435-439) is byte-for-byte the pre-merge
    formula. `Weapon::new`, `spec()`, `can_fire()`, `begin_reload()`,
    `reload_progress()`, `accuracy()` unchanged in signature and effect.
  - `fire()` (lines 580-607) keeps the pre-merge damage model (full damage ×
    headshot, no falloff) and miss-end semantics. Legacy callers
    (`mission.rs:1223`) therefore see no damage change — at 140 m the rifle
    `fire()` still deals 25.0 where the new `hitscan()` deals 11.25 (45 %).
- **Divergences to be aware of:**
  1. **Two damage models now coexist** (`fire` line 593 vs `hitscan` falloff
     lines 624-625). The `ShotOutcome` doc (lines 501-502) says "kept for
     existing callers" but never warns there is no falloff; a caller migrating
     `fire` → `hitscan` silently changes long-range damage by up to 55 %.
  2. **Bloom tuning changed** (gameplay, not API): pre-merge decay 1.4/s,
     +0.11/shot, slope 1.9 for both kinds; now decay 0.7/0.8 per s,
     +0.20/+0.12 per shot, slopes 1.2/1.6 (lines 70-91, 376, 402, 460). Net
     sustained spread trajectories differ materially (slower recovery, faster
     pistol growth) — intentional-looking, but it is a behaviour break for
     anyone tuned against the old numbers.
  3. **Tie-break flipped:** an actor surface exactly at the wall plane
     (`t == world_t`) was selectable pre-merge (actor checked with `≤` cap and
     unconditional overwrite); now the wall wins (strict `<`, lines 544-545).
     Wall-wins is the correct reading of "actors behind a wall are never
     considered" (line 522). Also, external code that constructed `Weapon` via
     struct literal would no longer compile (new private fields) — no such
     caller exists in-repo (only `Weapon::new`, `mission.rs:251,454`).
- **Recommended fix:** document the `fire`/`hitscan` damage divergence on
  `ShotOutcome` (or deprecate `fire` damage in favour of `hitscan`); note the
  bloom retune in the changelog/commit body.

---

## Verified-correct summary (no action)

- **Recoil stability:** semi-implicit Euler with the 1/30 s cap cannot explode
  for finite moderate `dt` (eigenvalue modulus < 1, QA-W02); snap-to-rest
  prevents drift (lines 204-213); same-sequence determinism holds (shipped
  test lines 769-784) and the shipped loop is fixed-60 Hz
  (`prologue/src/lib.rs:41`).
- **Bloom growth/decay/clamp:** per-shot growth and time-linear decay are
  `dt`-partition independent up to float rounding; spread is capped at
  `base × max_bloom_mult` (lines 456-462); zero/negative `dt` cannot inflate
  bloom.
- **Hitscan nearest-hit:** the world distance caps the capsule test
  (`weapons.rs:530-544`), so actors behind walls (including terrain from
  `raycast_level`) can never be selected; strictly-nearer wins with a
  deterministic first-in-slice tie-break among actors and wall-wins on
  actor==wall ties; dead actors are skipped (lines 541-543). Shipped tests
  cover nearest-of-two, dead-skip, and wall-block (lines 828-877).
- **Falloff continuity:** `damage_at` is continuous at the 40 %-range knee
  (full damage, line 138) and at max range (0.45 × damage, t clamped, line
  141), and plateaus beyond — no jump at max range (rifle: 25.0 at 56 m,
  11.25 at 140 m and beyond; simulated). Hitscan cannot hit beyond
  `spec.range` by construction, so the plateau is unreachable in normal flow.
- **Fire accumulator at shipped rates:** exact over 60 s simulated bursts at
  every frame rate ≥ 30 Hz with per-frame polling (QA-W03).
- **Events:** bounded, FIFO-ordered under overflow; `take_events` clears
  (QA-W08); reload start/finish and muzzle/dry ordering match the code paths
  that emit them (shipped tests lines 948-974).
- **Capsule normals** for ordinary side/top/bottom surface hits are exact
  unit normals (QA-W07 examples).
- **No panic** was found from hostile `WeaponSpec` values (zero mag,
  0/∞/NaN rpm, NaN spread) on any traced path in `weapons.rs` — the failure
  mode is silent wrong numbers (QA-W06), and `Weapon` cannot be fed a hostile
  spec at all through its constructor.

## Test-coverage gaps in the shipped suite (would have caught the above)

1. Recoil: no cross-partition tolerance test, no `dt ∈ {0, negative, NaN, ∞,
   huge}` test, no settle-time bound other than "settled by tick 240".
2. Accumulator: no `dt > fire_interval` case, no tick-without-poll case, no
   reload-completion-while-held case for either mode.
3. `try_fire`: no press-during-cooldown/reload, no run-dry-while-held, no
   mode-switch-while-held test; DryFire reason (cooldown vs empty) untested.
4. Events: no overflow (>32 undrained) test; no ordering assertion beyond
   `contains`.
5. Hitscan: no actor==wall tie, origin-inside-capsule, non-unit/zero/NaN dir,
   zero/negative height/radius, or integration-level falloff-at-range test
   (`damage_falls_off_with_distance` tests `damage_at` only); no
   `fire()`-vs-`hitscan()` damage parity/divergence test.
6. Hostile `WeaponSpec` / pub-field tampering: no tests at all.
