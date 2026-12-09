# Adversarial QA v2 — vehicle dynamics fixes (`b681aec`)

Scope: `crates/gameplay/src/handling.rs` in commit `b681aec`
("real wheel-slip state, bounded top speed, ABS/TC hysteresis, load-transfer
physics and dt substepping", +827/−221, that file only), against the claims
in the previous review (`docs/reviews/qa-vehicle.md`, QA-V01…V15).

No source files were modified. The only file written is this report.

## Method

- `cargo test -p ow-gameplay` — **80 passed, 0 failed** (37 in
  `handling::tests`). All findings below are behaviour/coverage gaps the
  shipped tests cannot see, not shipped-test failures.
- Throwaway probe binaries under `%TEMP%\qa-vehicle-v2-probe` (`probe`,
  `probe2`, `probe3`, `probe4`), driven against `ow_gameplay::handling`.
  Numeric claims are probe output unless marked analytic/code-inspection.
  Probe areas: coast-perturbation decay vs speed/grip/mass (Euler
  stability), launch time-series, brake-to-stop over 20 s (forward/reverse,
  service/handbrake, default + shipped SUV configs), top-speed runs (120 s),
  ABS/TC toggle/scale/slip time-series and threshold scans, 60 s static
  settles across mass/geometry, forced-roll anti-roll saturation, drive-bias
  matrix, `dt`-partition invariance, construction-sanitisation table, and
  post-construction public-field mutation.

Severity: **High** = wrong results on plausible/default inputs;
**Medium** = wrong results on edge/extreme/config-dependent but
sanitiser-legal inputs; **Low** = reporting/API/cosmetic or narrow-edge issues.

**Headline:** most claimed fixes verify (top speed 241/281 km/h analytic ✓,
ABS/TC hysteresis deadband ✓, load conservation exact ✓, bias totals ✓,
`dt≤0/NaN/∞` no-op ✓, construction sanitisation ✓). Two core defects
remain, both rooted in the new wheel-spin integrator: it is explicit-Euler
**unstable below a grip-dependent critical speed** (every launch, parking
manoeuvre and stop is in the unstable zone), and that instability pumps a
**0.30–0.35 m/s creep limit cycle** that makes the car roll forever with the
brake floored — on the default config and on the shipped SUV config.

## Findings summary

| ID | Sev | Area | One-line |
|----|-----|------|----------|
| QA2-V01 | High | Wheel Euler stability | `dt·λ>2` below `v_crit≈4–13 m/s` (grip/mass-dependent): launch/coast oscillation never decays, locked wheel spins backwards, `dt`-partition-dependent trajectories |
| QA2-V02 | High | Brake-to-stop | Creep limit cycle pinned at +0.350 / −0.350 m/s (default) and +0.297 m/s (SUV) forever with brake floored; handbrake-only jitters ±0.09 m/s, never settles |
| QA2-V03 | Medium | Static load | Sanitiser-legal configs fail: mass 100 kg (the sanitiser floor) pogos to 4.5 m forever; `rest_length ≲ 0.8·travel` rests on the ground clamp at 10–23 % of weight |
| QA2-V04 | Medium | Reverse | Still no reverse drive: throttle torque is always forward; reverse gear is cosmetic and TC misreads reverse rolling as wheelspin |
| QA2-V05 | Medium | Sanitisation scope | Construction-snapshot only: post-`new()` writes to public `handling` fields (mass/grip/drag NaN) permanently poison state |
| QA2-V06 | Medium | ABS/handbrake | ABS modulates the handbrake itself (not just reporting): handbrake stops shorten 28.5→21.5 m and drift yaw is suppressed ~57 % |
| QA2-V07 | Low | Top speed edge | `drag_coefficient=0` (sanitiser-legal) → unbounded speed: 465 km/h at 120 s and rising |
| QA2-V08 | Low | TC flag / fallbacks | TC-active flag stays set ~0.8 s after TC is disabled; NaN fallbacks inconsistent (brake/drive→0 vs mass→default); stiffness boost can exceed the sanitiser's own 1e6 cap |
| QA2-V09 | Low | Transmission | Gear ratios still have zero effect on force (identical 2 s speed for ratios 0/−5/0.8/3.8); purely cosmetic RPM/gear |
| QA2-V10 | Low | Slip reporting | Floor + Euler overshoot corrupt reported slip at low speed (locked wheel at 0.5 m/s reports *positive* +0.24); ±3 clamp hides burnout severity |

---

### QA2-V01 — High — Wheel-spin explicit Euler is unstable at low speed

- **Where:** `handling.rs:658-683` (integration `ω1 = ω0 + dt/I·(T_drive −
  T_brake − r·Fx(κ0))`, comment at 659–660 claims "explicit integration …
  is stable at the fixed substep size"), `WHEEL_INERTIA=8.0` (105),
  `OPTIMAL_SLIP=0.15` (95), `SLIP_SPEED_FLOOR=2.5` (102, 536).
- **Analysis.** Below the grip peak the curve is linear,
  `Fx = grip·κ/OPT`, `κ=(ωr−v)/v_ref`, so the wheel dynamics have rate
  `λ = r²·grip / (I·OPT·v_ref)`. Explicit Euler is stable only for
  `dt·λ < 2`, i.e. above `v_crit = (dt/2)·r²·grip/(I·OPT)`:
  default car `4.1 m/s`, SUV (2100 kg) `5.6 m/s`, grip 2.5 `7.6 m/s`,
  5000 kg `13.3 m/s`. `grip ∝ N ∝ mass`, and `I=8` is fixed for every
  mass, so heavier/more-grippy vehicles are unstable to higher speeds.
  At the slip floor (`|v|<2.5`) `λ≈198/s` for the default car,
  `dt·λ≈3.3` — deep in the divergent alternating regime; the saturation
  of the grip curve bounds it into a 2-cycle limit cycle instead of blow-up.
- **Evidence (probe, coast with ω perturbed +1 m/s surface, 2 s):**

  | config | predicted v_crit | unstable (late err max, sign flips/120 steps) | stable |
  |---|---|---|---|
  | default | 4.1 m/s | 3 m/s: 0.81 m/s, 118 flips; 4 m/s: 0.49, 118 | 5, 6 m/s: 0.000 |
  | SUV 2100 kg | 5.6 m/s | 4 m/s: 1.13, 118; 5 m/s: 0.94, 120 | 6, 8 m/s: 0.000 |
  | grip 2.5 | 7.6 m/s | 6 m/s: 1.42, 119 | 10 m/s: 0.000 |
  | 5000 kg | 13.3 m/s | 10 m/s: 2.26, 119 | 20 m/s: 0.000 |

  Every prediction confirmed. The perturbation does not decay at all below
  v_crit — slip readings sit in a permanent ±0.3 oscillation.
- **Launch evidence (default, full throttle from rest):** wheel surface
  speed swings −0.15 → 1.22 → 0.01 → 1.42 m/s in the first 10 steps while
  the car is at ~0.5 m/s; vehicle speed is non-monotonic
  (0.184→0.177→0.278→0.308→0.286…). SUV launch: error sign flips 21 times
  in the first 0.5 s. Average progress still happens (the cycle is
  zero-mean-ish), but slip/skid/ABS/TC inputs and tire force chatter at
  30 Hz during every launch, creep and parking manoeuvre.
- **Locked-wheel evidence:** ABS-off 40 kN stop from 10 m/s — wheel
  surface speed reaches **−1.47 m/s (spinning backwards) for 29 frames**
  while the car moves forwards, slip to −1.57. Contributing bug:
  the zero-crossing clamp at 676 requires `omega0 * omega1 < 0`, which is
  false when `omega0 == 0`, so a locked wheel is free to spin backwards
  on the next step.
- **`dt`-partition dependence (the substepping claim):** identical
  0.1 s launch gives `z=0.0278 m, v=0.446` as 6×1/60 but `z=0.0144,
  v=0.291` as 60×1/600; 0.5 s launch spread is `z∈[0.369, 0.519]`,
  `v∈[1.47, 2.01]` across partitions. Duration is preserved, trajectories
  are not: 1/60 steps are unstable, 1/600 steps are stable. (Callers at
  exactly 1/60, e.g. the prologue, at least get consistent steps — see
  Verified-correct.)
- **Fix:** make the wheel update implicit in the tire force. In the linear
  region this is closed-form:
  `ω1 = (ω0 + dt/I·(T_d − T_b + r·grip·v/(OPT·v_ref))) / (1 + dt·λ)`;
  in the saturated region use 2–3 Newton/fixed-point iterations or
  adaptive internal wheel substeps with `dt_w ≤ 0.3/λ`. Also scale
  `WHEEL_INERTIA` with vehicle mass/driveline instead of a universal 8,
  and fix the `omega0==0` exemption in the brake crossing clamp (676).
  Regression test: coast-perturbation decay at 2.5 m/s must decay
  monotonically; launch slip must not flip sign step-to-step.

### QA2-V02 — High — Brake-to-stop ends in a 0.3 m/s creep limit cycle

- **Where:** brake taper `handling.rs:617` (`|v|/0.5`), wheel integration
  661–679, stop clamp 751–758 (only when `brake>0 && throttle==0`, and
  only on a zero-crossing or when post-step `|v|<0.02`).
- **Evidence (probe, 20 s brake holds; last-5 s window):**

  | scenario | result |
  |---|---|
  | default brakes (8500 N) from 25 or 10 m/s | `v` pinned at **[0.350, 0.350] m/s**, creep **1.746 m / 5 s**, never `|v|<0.02` in 20 s |
  | shipped SUV (12000 N, 2100 kg) from 10 or 25 m/s | pinned at **[0.297, 0.297] m/s**, creep **1.478 m / 5 s** |
  | reverse, default brakes from −10/−3 m/s | pinned at **−0.350 m/s**, creep −1.745 m/5 s |
  | handbrake-only from 10/3/1/−5 m/s | crosses zero but never settles: `v∈[−0.089, +0.101]`, wheel surface ±0.8 m/s forever, small net creep |
  | brake 20000 N or 40000 N, or brake+handbrake | stops cleanly, creep 0.000 m (threshold between 12000 and 20000 N total) |

  Series detail (default, from 10 m/s): by t=2 s the car is at
  `v=[0.350,0.352]` per 0.5 s block for the remaining 18 s while front
  wheel surface speed cycles `[0.00, 0.80]` m/s every step (brake locks
  it, tire torque spins it up, brake relocks it — the QA2-V01 2-cycle).
  Mean tire force ≈ 0, so the tapered brake does **zero net work** and
  the car creeps at 1.26 km/h (0.297 m/s = 1.07 km/h for the SUV)
  indefinitely with the pedal floored. Forward KE even *gains* on 50
  steps during such a stop (max +32 J/step in probe).
- **Why the shipped test misses it:** `braking_at_standstill_does_not_creep`
  (1237) starts from exact equilibrium (`ω=v=0`, unexcited — passes), and
  `brake_from_speed` uses 40000 N brakes (above the escape threshold).
  Real brake-to-stop on shipped configs excites the cycle.
- **Fix:** root-cause QA2-V01 (stable wheel integration breaks the pump),
  plus a static hold independent of the cycle: extend the stop clamp to
  `(brake>0 || handbrake) && throttle==0` and, inside the taper zone
  (`|forward_speed| < BRAKE_TAPER_SPEED`), zero the forward velocity
  component when brake demand is present — the current clause-2
  (`after<0.02`) never fires because the cycle sits at 0.30–0.35.
  Handbrake-only is currently excluded from the clamp entirely (751),
  hence the ±0.09 m/s jitter. Regression test: brake-to-stop (not
  from-rest) on default *and* SUV configs ⇒ `|v|<0.02` and
  last-5 s creep < 1 cm, forwards and in reverse.

### QA2-V03 — Medium — Sanitiser-legal configs fail static load

Verified first: equilibrium **is exact** for mass 500–20000 kg with
default geometry after a 60 s settle (total normal = weight, ratio
1.000; the stiffness boost at 896–898 works when geometry permits).
Two legal-but-broken corners remain:

- **(a) Mass 100 kg — the sanitiser's own floor — pogos forever.**
  `MIN_MASS=100` (149) with default stiffness 38000 N/m needs only
  6.5 mm of compression; equilibrium origin height 0.434 m is 6 mm above
  the airborne threshold (ray bottom). Spawned at `new()`'s y=0.5 (274),
  after 60 s the car is still in a self-sustained bounce:
  `posY∈[0.223, 4.542] m`, total load `[0, 100979] N` (103× weight),
  airborne 117/120 frames. Mass 150+ settles perfectly; spawning at the
  equilibrium height also settles — the trigger is the landing
  discontinuity feeding the finite-difference damper (394–399;
  clamped velocity ±5 × 3400 N·s/m = 17 kN/wheel ≈ 69× static load per
  wheel at this mass). Any input `mass<100` is clamped *into* this
  broken config.
- **(b) `rest_length ≲ 0.8·travel` rests on the ground clamp.**
  The boost targets compression `0.8·travel` (896–898) but equilibrium
  suspension length is `rest − 0.8·travel`, which is negative for
  e.g. travel 0.5/rest 0.1 (ratio **0.100** of weight, posY pinned at
  the 0.05 clamp) and travel 0.22/rest 0.1 (ratio **0.227**). Both
  fields are independently sanitiser-legal (881–885); the combination
  is never cross-validated. Grip is then computed from 10–23 % of the
  intended load indefinitely.
- **Fix:** cross-validate in `sanitize_handling`: require
  `rest_length ≥ 0.8·travel + min_length` (clamp travel down or rest
  up); spawn at the computed equilibrium height in `new()`; compute
  damper velocity from mount-point body velocity
  (`(v+ω×arm)·up`) instead of length differencing and cap damper force
  to a multiple of static wheel load — this also removes the landing
  energy injection behind (a). Add masses 100 and 20000 plus
  rest/travel corner combos to `static_load_matches_weight…` (with a
  settle long enough for boosted heavy cars: 120 steps is not enough
  at 20000 kg, ζ≈0.05).

### QA2-V04 — Medium — Still no reverse drive (v1 QA-V14 open)

- **Where:** drive torque `handling.rs:553-562` is always positive
  (forward) regardless of gear or travel direction; the reverse-gear
  branch (791–796) only sets the display gear/RPM.
- **Evidence:** throttle from −10 m/s (wheels synced backwards):
  `v = −10 → −6.6 (1 s) → −2.8 → +0.7 (3 s) → … → +22.5 (10 s)`, gear 6.
  The car cannot be driven backwards at all; meanwhile it reports
  `current_gear=-1` while reversing. Strong-drive reverse throttle also
  immediately latches TC (`traction_control_active=true` at step 0,
  probe4) because reverse rolling produces positive kinematic slip
  against the always-forward drive torque (566) — TC cuts the (forward)
  torque for the wrong reason.
- **Fix:** gear-aware drive sign with a real reverse input (or
  brake-at-standstill ⇒ reverse, as a design decision), and define TC
  slip relative to commanded torque direction. At minimum document
  that reverse driving does not exist so gear=-1 is not mistaken for it.

### QA2-V05 — Medium — Sanitisation is construction-snapshot only

- **Where:** `sanitize_handling` runs once in `new()` (258–259); all
  `handling` fields are `pub` (233–234). In `step()`, only pedals are
  re-sanitised (347–349). Gravity reads raw `handling.mass` directly
  (738) while acceleration uses `mass.max(1.0)` (741) — inconsistent.
- **Evidence (probe, mutate after `new()`, then run):**

  | mutation | result |
  |---|---|
  | `handling.mass = NaN / 0 / −100` | position & velocity NaN within 2 s, permanent |
  | `tire_grip_longitudinal = NaN`, `drag_coefficient = NaN` | permanent NaN state |
  | `drive_force = NaN`, `brake_force = ∞` | car frozen, reported `slip_ratio = NaN` every step (κ from NaN ω1 at 681–682; ω0 recovery at 537 doesn't fix the report) |
  | `drive_bias_front = 2.0` (AWD) | counter-thrust returns (front ×2, rear ×−1) |
  | `wheels[0].wheel_radius = NaN/0/−1` | degraded (wheel carries 0 / car sinks to clamp), finite |

  Contrast — these areas **are** robust even post-construction:
  wheel `angular_velocity=NaN/∞` recovers (537–541), direct-field pedal
  NaN/∞ recovers each step, and the gear guard (802–809) survives
  `gear_count=10, current_gear=10` mutation with no panic.
  The shipped test suite itself writes `car.handling.brake_force`
  post-construction (1278), so this is an established usage pattern.
- **Fix:** re-sanitise `handling` in `step()` (it is ~20 clamps) or make
  the field private behind a sanitising setter; use one sanitised mass
  source for gravity and inertia; guard `grip_limit`/drive/brake torques
  for finiteness at point of use. `position`/velocity writes remain the
  caller's responsibility (documented contract would suffice).

### QA2-V06 — Medium — ABS modulates the handbrake, defeating it

- **Where:** handbrake force is added into `total_brake` (611–616),
  ABS availability/targets use `total_brake` (621–629), and the scaled
  product drives the wheel (656). The comment (608–609) says the
  handbrake is "included in the ABS estimate so a locked rear wheel is
  reported" — but the code also *scales* it.
- **Evidence (probe, from 15 m/s, handbrake only):** ABS on —
  stopping distance **21.48 m**, max rear slip 0.83; ABS off —
  **28.49 m**, max rear slip 1.39. Handbrake + steer: yaw rate
  **0.064 vs 0.150 rad/s** with ABS on (−57 %), rear slip −0.19 vs −1.16:
  the drift the handbrake exists to initiate does not happen.
  `skid_intensity` is nonetheless forced to 1.0 for handbrake rears
  (722–723) even at slip −0.19.
- **Fix:** apply `brake_scale` to the service-brake component only;
  keep handbrake torque mechanical (optionally include it in the
  *reporting* estimate). If modulating the handbrake is intentional,
  document it as a design decision and gate it separately.

### QA2-V07 — Low — Zero drag ⇒ unbounded top speed

`drag_coefficient` clamps to `[0, 2]` (858–859), and with Cd=0 the power
cap (`F·v = const`, 560) is the only resistance: probe reaches
**465 km/h at 120 s** (324 km/h at 60 s), growing as √t without bound —
the shipped `<320 km/h` test only covers Cd=0.32 configs. Fix: floor Cd
above 0 or add a small rolling-resistance force. (Normal configs are
verified correct — see below.)

### QA2-V08 — Low — TC flag latch after disable; inconsistent NaN fallbacks; stiffness cap bypass

- `w.traction_control_active = engaged || (drive_force>0 && scale<0.99)`
  (601–602) has no enabled/available check, unlike ABS (652 requires
  `abs_available`). Probe: disabling TC mid-launch leaves
  `traction_control_active=true` for ~50 steps (~0.8 s) while slip runs
  uncontrolled to the 3.0 report cap. Fix: mirror the ABS condition.
- NaN fallbacks in `sanitize_handling` are inconsistent: mass/drag/
  steering/grips → default, but `drive_force`, `brake_force`,
  `handbrake_force`, both dampings, anti-roll and (for AWD)
  `drive_bias_front` → **0** (862, 869–871, 877–880, 887). A single NaN
  brake column silently deletes all braking; a NaN drive column makes
  an immovable car, with no signal. Prefer defaults uniformly.
- The stiffness boost (896–898) runs *after* the 1e6 clamp (874–876):
  mass 20000 + travel 0.05 yields `k=1,226,250 N/m`, above the
  sanitiser's own cap. Harmless here, but the cap is not a cap.

### QA2-V09 — Low — Gear ratios still cosmetic

`update_transmission` (788–822) sets RPM/gear display only; drive force
depends on throttle, bias and the speed-based power cap, never on gear.
Probe: 2 s full-throttle speed is **identical (6.91 m/s)** for all gear
ratios ∈ {0.8, 3.8, 0, −5} (RPM differs: 2500/7500/800/800). The power
cap correctly bounds top speed without gears (v1 QA-V03's core ask),
but "automatic transmission" remains theatre — document or wire ratios
into the power/torque curve.

### QA2-V10 — Low — Reported slip is distorted at low speed

With the 2.5 m/s floor (536), a locked wheel reports
`κ = −v/2.5` instead of −1 (by design), but combined with QA2-V01
overshoot the *sign* is wrong at crawl speeds: locked wheel after one
step reports **+0.092 at v=0.1, +0.237 at v=0.5** (true κ=−1), only
reaching −0.68 at 2.5 m/s and −0.92 at 10 m/s. Consumers using
`slip_ratio` for skid/audio/HUD get nonsense below ~2 m/s, and the ±3
report clamp (109, 682) makes a sustained burnout (`κ≫3`, probe:
slip pinned at exactly 3.000) indistinguishable from a
moderate spin. Fix primarily via QA2-V01; consider reporting the
unfloored ratio with a separate low-speed validity flag.

---

## Verified-correct (claims that hold)

- **Wheel spin/slip core:** at ≥5–6 m/s wheels track ground speed
  (shipped tolerance met, probe-confirmed); hard braking with ABS off
  locks wheels, slip → −1 territory, stopping distance 35.8 m vs
  26.1 m ABS (probe, 25 m/s, 40 kN). Grip curve peaks exactly at
  `OPTIMAL_SLIP` (μ(±0.15)=±1, μ(0)=0, μ(NaN)=0 — 960–986), falls to the
  0.65 slide fraction by |κ|=0.3 and stays there (locked κ=−1 ⇒ −0.65);
  lateral scale 1.0 at/below optimum → 0.3 sliding (993–999). Reverse
  rolling slip sign is correct (synced reverse coast κ≈0; locked in
  reverse κ>0 ⇒ forward tire force). Only the low-speed integration
  regime fails (QA2-V01/V10).
- **Top speed:** default **239.4 km/h at 120 s** (analytic terminal
  `(5200·25/(0.5·1.225·0.32·2.2))^(1/3)` = 241.4 km/h), SUV **277.8**
  (analytic 281.0) — the claimed ~241/281 are correct. Energy is
  consistent: above 25 m/s demanded power is constant
  (`F=P/v`), and the cruise acceleration shortfall vs the naive
  `(P/v−drag)/m` prediction (0.779 vs 0.944 m/s² at 50 m/s) is exactly
  explained by wheel-inertia effective mass,
  `m + n_driven·I/r² = 1550+277` (AWD) ⇒ 0.80 predicted. No energy gain
  at terminal speed (a→0 ⇒ wheel KE rate →0).
- **ABS hysteresis:** engage κ>0.1725 (norm 1.15), release κ<0.135
  (norm 0.9). With 20–40 kN brakes the slip settles **inside the
  deadband** (κ≈0.155–0.167) with steady brake scale; aggregate flag
  toggles exactly **2×** per stop (engage, then low-speed cut-out) —
  no chattering at speed in any probe. Low-speed cut-out works: flag
  drops within ~5 steps of crossing 2.2 m/s (621–624), wheels lock
  below cut-out by design, strong-brake stops still end cleanly.
  Stop distance ABS 26.1 m vs locked 35.8 m from 25 m/s (−27 %).
  Steering preserved: lateral/forward velocity ratio 0.274 (ABS) vs
  0.171 (locked) in the shipped manoeuvre, front slip −0.46 vs −1.51.
  Engagement threshold scan (25 m/s→2 s): never engages at 8500/12000 N
  (below tire limit — correct, cf. `abs_is_not_needed_for_the_suv_baseline`),
  engages at ≥20000 N and at the parser maximum 30000 N.
- **TC:** engages only when drive torque exceeds peak tire torque
  (574–576); threshold scan: idle on default drive and grip 0.5,
  engages at grip 0.2 (parser floor) and 20 kN drive; ≤2 flag toggles
  per launch; strong-launch (40 kN) final speed 53.5 m/s with TC vs
  42.1 without (keeps tire near peak instead of sliding at 0.65);
  settles at slip ≈0.13. No chattering observed at speed.
- **Load transfer:** explicit accel-based transfer is gone; transfer now
  comes from contact-patch pitch/roll through the springs (713–714)
  plus axle-local anti-roll. Braking front−rear differential matches
  `m·a·h/WB` to **1 %** (default, 2100 kg, soft-spring configs; probe
  ratios 1.01). Conservation is exact in every probe:
  `Σ suspension_load = Σ normal_load` and `Σ load_transfer = 0` to
  <0.001 N, including falls/landings. Anti-roll saturation stays
  inside its axle: max axle-sum leak **0.000 N** even at k=1e6 with a
  forced 0.35 rad roll-drop (the `anti_roll_delta` clamp at 913–922
  plus zero-sum transfer makes `distribute_loads` an identity here;
  the airborne spill pass at 455–474 is now effectively dead code).
  Downforce is carried by the springs: at 51 m/s
  `Σ normal = weight + downforce` to 0.1 %.
- **Drive bias:** after sanitisation the implied total demand equals
  `drive_force` for **every** drivetrain × bias ∈ {0, 0.4, 1, 2, −1,
  NaN, ∞} (FWD→1.0, RWD→0.0, AWD→clamped bias; 902–906). 1 s
  accelerations are sane (RWD 3.30, FWD 3.68, AWD 3.22 m/s).
- **`dt` handling:** `dt≤0`, NaN, ±∞ are exact no-ops (332–334);
  huge `dt` (10, 1e30, f32::MAX) clamps to 1 s of finite simulation;
  1×0.1 ≡ 6×1/60 and 1×1.0 ≡ 60×1/60 **bit-identical** (same substeps);
  tiny `dt` is no longer upcast (6000×1e-5 advances 0.06 s of sim, not
  0.6 s). Teleport damper spike is bounded: 25.4 kN/wheel after a
  0.30 m teleport at any `dt` (vs 70 kN–10 MN pre-fix). Remaining
  defect is only trajectory-level partition dependence via QA2-V01.
- **Construction sanitisation & gear guard:** mass 0/−5→100,
  NaN/∞→1550, 1e9→20000; gear_count 10→6, 0→1; grips floored/clamped
  0.05–2.5; ratios NaN→1.0, ±huge finite; all probed configs stay
  finite and drive. Gear index is clamped before indexing (802–809)
  and survives post-construction `gear_count=10/current_gear=10`.
  Direct-field NaN/∞ pedals/steer recover within one step (347–349).

## Suggested regression tests (priority order)

1. Brake-to-stop creep: default and SUV configs, forwards and reverse,
   20 s of held brake ⇒ `|v|<0.02` by stop+2 s and <1 cm creep in the
   last 5 s; handbrake-only variant ⇒ wheel surface speed →0, no jitter
   (QA2-V02).
2. Wheel-integrator stability: coast-perturbation at 2.5 m/s decays to
   <0.05 m/s surface error within 1 s without sign alternation; locked
   wheel never spins backwards; 0.5 s launch partitions
   (1/60 vs 1/600) agree within 2 % (QA2-V01).
3. Static load corners: mass 100 (spawned via `new()` defaults) and
   20000 with 60 s settle; rest/travel combos (0.1/0.5, 0.1/0.22)
   ⇒ total load within 2 % of weight, origin off the clamp (QA2-V03).
4. Post-construction mutation: `handling.mass/grip/drag = NaN` after
   `new()` ⇒ state stays finite (QA2-V05) — or document/privatise.
5. Handbrake+ABS contract: handbrake-only stop distance and yaw with
   ABS on must match the documented intent (QA2-V06).
6. Cd=0 top-speed bound; TC-disable flag drops immediately (QA2-V07/V08).
