# Adversarial QA — vehicle dynamics (`2027c33`)

Scope reviewed:

- `crates/gameplay/src/handling.rs` — anti-roll bars, weight transfer, ABS,
  traction control, tire slip curve, contact-patch torque, `dt` clamping
  (the whole commit `2027c33`: 738 insertions, 72 deletions, that file only).
- Supporting files read where the sim delegates to them:
  `crates/gameplay/src/handling_data.rs` (parser → `HandlingConfig`),
  `prologue/src/vehicles.rs`, `prologue/src/handling.rs`,
  `prologue/src/mission.rs`, `prologue/src/app.rs`, `crates/math/src/vec.rs`.
- No source files were modified. The only file written is this report.

## Method

- Baseline, run in the working repo and in a clean `git archive` of HEAD:
  `cargo test -p ow-gameplay handling` — **23 passed, 0 failed**.
  (An early run in the dirty main workspace failed to compile inside an
  unrelated parallel agent's in-flight `ow-physics/broadphase.rs` WIP;
  the clean-archive run and a later main-workspace run both pass.)
  All findings below are therefore *coverage/behaviour gaps in shipped
  tests*, not shipped-test failures.
- A throwaway probe test crate (`tests/qa_probe_vehicle.rs`, `qa_probe2.rs`,
  `qa_probe3.rs`) was built under `%TEMP%\opencode\ferge-head-qa`, an exported
  copy of HEAD (temp copy only; repo sources untouched), and driven against
  `ow_gameplay::handling`. Numeric claims are probe output unless marked
  “code inspection”/“analytic”.
- Probes: 10 s standstill brake/handbrake holds; low-speed brake-to-stop;
  reverse+throttle/brake; both-pedals; NaN throttle/brake/steer;
  120 s full-throttle top-speed runs; steady braking/lateral transfer
  decomposition (base spring load vs explicit transfer vs physical
  `m·a·h` transfer); anti-roll saturation; drivetrain-bias demand accounting;
  ABS/TC engagement on shipped/parser-bounded configs; `dt` extremes
  (1e-5…1.0 s); invalid configs (mass 0, gear_count 10); airborne pitched
  fall/landing; 0.30 m teleport and `ground_y` jump suspension spikes;
  ABS/TC scale time-series; one-frame-lag trace. A temporary instrumentation
  patch in the *temp copy only* measured per-wheel combined-slip ratios.

Severity: **Critical** = core invariant broken on plausible inputs;
**High** = wrong results / crash / permanent state poisoning on plausible
inputs; **Medium** = wrong results on edge, extreme or config-dependent
inputs; **Low** = robustness, misleading API/stats, mostly unreachable paths.

**Headline:** the merge is not broken in the ways its own tests guard
(anti-roll *sign*, weight-transfer *direction*, load conservation in normal
grounded operation, ABS/TC steady-state stability all verified — see
“Verified-correct” below). It is broken in what the tests cannot see:
slip is demand, not wheel state; braking at standstill injects energy and
creeps; load transfer double-counts against the springs; heavy (prologue
SUV) cars rest on the ground clamp at 60–74 % of their weight; and ABS/TC
never engage at all on the shipped prologue tunings.

## Findings summary

| ID | Severity | Area | One-line |
|----|----------|------|----------|
| QA-V01 | High | Brake at standstill | `brake_sign` flips every frame; strong brake creeps the stopped car 0.72 m in 10 s |
| QA-V02 | High | Slip semantics | `slip_ratio` is demand/grip; wheel `angular_velocity` is dead — no lockup/wheelspin is ever measured |
| QA-V03 | High | Energy / top speed | Speed-independent drive force: 579 km/h (default) / 727 km/h (SUV baseline) terminal velocity |
| QA-V04 | High | Robustness | NaN brake propels the car; NaN steer poisons state forever; mass 0 → NaN; `gear_count>6` → panic |
| QA-V05 | Medium | Weight transfer | Explicit transfer double-counts spring pitch/roll: steady total ≈151 % of physical; per-wheel denominator is also 2× too large; 1-frame lag; gravity leaks in while pitched/airborne |
| QA-V06 | Medium | Static load / clamp | Cars heavier than ~1550 kg rest on the `position.y` clamp carrying 60–74 % of weight; grip uses redistributed load while chassis force uses pre-transfer load |
| QA-V07 | Medium | Anti-roll saturation | Global proportional residual leaks a saturated front bar's load into the rear axle; counter-roll torque is applied unclipped |
| QA-V08 | Medium | ABS/TC scalers | Stable but algebraic; no hysteresis or low-speed cut-out; blind to handbrake; inert on every shipped tuning |
| QA-V09 | Medium | Drive bias | Incoherent `drivetrain`+`drive_bias_front` silently deletes 40–60 % of drive force; out-of-range bias creates counter-thrust |
| QA-V10 | Medium | `dt` clamp | `MIN_DT` upcast runs tiny-`dt` callers up to 10× fast; `MAX_DT` silently discards time below 30 fps (prologue unaffected: fixed 1/60) |
| QA-V11 | Low | Suspension damper | Finite-difference damper spikes on teleports/`ground_y` jumps: 70 kN/wheel for a 0.30 m snap, 10.2 MN at `dt=1e-4` |
| QA-V12 | Low | Combined slip | No friction ellipse: instrumented hard manoeuvres exceed the circle by up to ~6 %; lateral clamp `1.5·N` ignores `tire_grip_lateral` |
| QA-V13 | Low | Grip curve shape | Value-continuous at the optimum but kinked (1 → −0.35) and flat past slip 2; reported slip unbounded; `curve(NaN)=+0.65` |
| QA-V14 | Low | `handling_data` / prologue | Parsed config *replaces* SUV baseline (loses 8200 N drive); pursuit cars ignore parsed handling; fixed physics geometry ≠ SUV; no reverse input exists |
| QA-V15 | Low | Load-conservation edges | Spill dropped when grounded load ≈0 breaks the documented zero-sum invariant; `anti_roll_load` field overstates its contribution after clipping |

---

### QA-V01 — High — Braking a stopped car creates motion (and energy)

- **Where:** `crates/gameplay/src/handling.rs:555-564`
  (`brake_sign = if forward_speed > 0.0 { -1.0 } else { 1.0 }`,
  `net_demand = drive_force + brake_sign * brake_force`,
  force = `grip_limit * longitudinal_grip_curve(slip_ratio)`).
- **Evidence (probe, 600 steps @ 60 Hz from rest, brake held):**
  - Default config: velocity oscillates ±0.091 m/s, sign flips on 299/600
    frames, net displacement ≈ 0.
  - Strong brake (`brake_force: 40_000`, the test-suite ABS config):
    velocity flips **599/600 frames**, range [−0.025, +0.186] m/s, and the
    car **creeps 0.717 m forward in 10 s**, ending with `abs_active=true`,
    `brake_scale≈0.45`, slip ≈ −1.06/−0.78.
  - Handbrake only: flips 528/600, ±0.105 m/s, −0.026 m net.
  - Brake-to-stop from 0.2 m/s ends *still moving backwards* at
    −0.405 km/h after 5 s. From 0.05 m/s it ends rolling forwards.
- **Why:** the demand model applies full brake magnitude in whichever
  direction opposes the current sign of `forward_speed`, with no taper as
  speed → 0 and no static-friction hold. Each step overshoots zero by
  `a·dt` (≈0.09–0.19 m/s here), the sign flips, and at `forward_speed==0`
  exactly the `else` branch makes the brake *propulsive* (+forward).
  The weight-transfer lag one frame later rectifies the oscillation into
  net creep in the strong case. A brake pedal doing positive work
  (`F·v > 0` starting from rest) is the energy-injection symptom of the
  demand-based model (QA-V02).
- **Interaction:** the prologue's destroyed-car path holds
  brake+handbrake forever (`prologue/src/vehicles.rs:103-107`), and the
  player mapping is S-key = brake (`prologue/src/mission.rs:995-1000`), so
  “hold S at a standstill” is a normal player input.
- **Fix:** taper brake force to zero as `|forward_speed| → 0` (or clamp
  the integrated velocity at the zero crossing: if the step would flip the
  sign of the wheel's longitudinal velocity, zero it and discard the
  remainder); treat `forward_speed == 0` as no brake thrust, not +1.
  Add a standstill test: 10 s of full brake/handbrake ⇒ |displacement|
  < 1 cm and |v| < 0.01 m/s.

### QA-V02 — High — “Slip ratio” is demanded force ÷ grip; wheels have no spin state

- **Where:** `handling.rs:488, 505, 537, 555-564, 139/175`
  (`grip_limit`, `drive_slip`/`brake_slip` from raw demand,
  `w.slip_ratio = net_demand / grip_limit`; `WheelState::angular_velocity`
  is initialised to 0 and never read or written again — grep confirms no
  other use).
- **Evidence:** force below the optimum is *exactly* the demand
  (`longitudinal_grip_curve(s)=s` for `|s|≤1`, lines 723-735), independent
  of wheel speed, vehicle speed and actual lockup. The shipped tests are
  therefore partly tautological: `abs_bounds_slip…` asserts the ABS-bounded
  “slip” (which is scaled demand ÷ grip, targeted at 1.0 by construction at
  `handling.rs:541`) is smaller than the unscaled one; “locked wheels”
  (test comment, `handling.rs:907-956`) are wheels whose *demand* exceeds
  grip while conceptually still rolling — `angular_velocity` stays 0
  throughout. A coasting car with genuinely locked wheels reports
  `slip_ratio = 0`; a perfectly rolling car at full demand reports 1.0.
- **Consequences:** ABS/TC cannot detect lockup from any state change
  (they are algebraic force limiters — see QA-V08); skid/smoke
  (`handling.rs:587-598`) is demand theatre; the lateral falloff
  (`lateral_grip_scale`, lines 742-745) keys off demand, so a handbrake
  “lock” only exists because handbrake force is added to demand;
  throttle acts identically at 0 and at 200 km/h (QA-V03).
- **Fix:** integrate a per-wheel spin state: wheel torque from
  drive/brake/handbrake demand, inertia `I≈m_wheel·r²`, ground reaction
  from the Pacejka curve at kinematic slip
  `κ=(ω·r−v)/max(|v|, ε)` (with a low-speed regularisation), and let
  ABS/TC modulate torque from measured `ω` vs `v/r`. If that is out of
  scope, rename `slip_ratio` → `demand_utilisation`, document that it is
  not a tire-state measurement, and drop the “locked wheel” test framing.

### QA-V03 — High — Engine force is speed-independent: 580–730 km/h terminal velocity

- **Where:** `handling.rs:492-498` (drive demand has no speed/RPM/gear
  term), preserved by the curve at 723-729 (identity below the optimum),
  drag at 601-604: `-v * (0.5*1.225*0.32*speed)` — i.e. `0.196·v·|v|` with
  an implicit 1 m² frontal area.
- **Evidence (probe, 120 s full throttle):** default config terminal
  **578.8 km/h** in 6th at clamped 7500 rpm (analytic equilibrium
  √(5200/0.196) = 163 m/s ≈ 586 km/h ✓); prologue SUV baseline
  (`drive_force 8200`, `prologue/src/vehicles.rs:48-60`) terminal
  **726.7 km/h**. Engine power `F·v` grows without bound until aero drag
  (with area missing by ~2.2×) finally balances it. `update_transmission`
  (lines 653-682) is cosmetic: RPM is derived from speed and clamped, and
  never feeds back into force.
- **Fix:** cap demanded force by power, `F ≤ P_max / max(|v|, v_launch)`,
  or scale by gear/RPM torque curve; multiply drag by a frontal area
  (~2.2 m² for the SUV). Add a top-speed sanity test per shipped config.

### QA-V04 — High — Non-finite inputs poison the sim; invalid configs panic or go NaN

- **Where:** `set_inputs` clamp at `handling.rs:258-263` (Rust `f32::clamp`
  passes NaN through); `update` guards only `dt` (lines 294-299);
  divisions by `handling.mass` at 612/635; `gear_ratios[gear_idx]` at
  669 with shift-up at 675-676.
- **Evidence (probe):**
  - `brake = NaN`: `service_brake` becomes NaN (the `>0` guard at 536 only
    skips ABS), `slip_ratio = NaN`, and `longitudinal_grip_curve(NaN)`
    evaluates to **+0.65** because Rust `f32::min/max` discard the NaN
    operand (lines 724-734). Result from 10 m/s: the car *accelerates to
    66 km/h in 1 s on a NaN brake*, slips reported as NaN.
  - `steer = NaN`: `steer_angle` NaN → wheel quaternion NaN → position
    and velocity NaN permanently (no recovery path anywhere).
  - `throttle = NaN` is accidentally safe only because of the `> 0.0`
    guard at line 492.
  - `mass = 0.0` (direct config): velocity NaN within 10 steps.
  - `gear_count = 10` (direct config): **panics** — `current_gear` reaches
    7 and indexes `gear_ratios[7]` of the 7-element array.
- **Mitigations already present:** the `handling_data` parser rejects
  non-finite tokens and clamps mass to [100, 20000] and gears to [1, 6]
  (`crates/gameplay/src/handling_data.rs:59-69, 180-214`), and the
  prologue only feeds it sanitised keyboard input at a fixed 1/60
  (`prologue/src/app.rs:315`). Direct `HandlingConfig` construction
  (public fields, used in `src/main.rs:165-170` and the external test
  suite) has no such protection, and `FourWheelVehicle::new`
  (lines 222-256) validates nothing.
- **Fix:** sanitise in `set_inputs` (`if !x.is_finite() { 0.0 } else {
  x.clamp(..) }`); guard `longitudinal_grip_curve`/`lateral_grip_scale`
  with `is_finite` → 0; validate/clamp the config in `new` (finite mass
  > 0, `gear_count ≤ 6`, stiffnesses/grips ≥ 0, bias in [0,1] — QA-V09);
  clamp `gear_idx` to the array length as belt-and-braces.

### QA-V05 — Medium — Weight transfer: double-counted, halved, lagged, and polluted by gravity

- **Where:** explicit transfer `handling.rs:404-415`
  (`shift = m·a·h / (8·HALF_*)`, `cg_height = position.y − ground_y`),
  tire contact-patch torque at 584-585 (which pitches/rolls the body so
  the *springs* transfer load into `base_load`), stored acceleration at
  625-632 (`(v_new − v_old)/dt` dotted with body forward/right, clamped
  ±30 m/s² per axis), applied next frame.
- **Direction is correct** (braking loads front, acceleration loads rear,
  rightward accel loads left — also asserted by shipped tests). Magnitude
  and bookkeeping are not:
  - **Double count (probe, steady braking, default config, a≈−5.41 m/s²):**
    spring base loads already carry F−R = 8673−6530 = **2143 N** of
    differential (≈ the physical `2·m·a·h/WB = 2112 N` with h = 0.34),
    and the explicit transfer then adds another **1055 N** differential
    (front 9200 vs rear 6002) ⇒ total 3198 N ≈ **151 % of physical**.
    The lateral probe shows the same ratio (base 1399 + anti-roll/weight
    1712 = 3111 vs physical side-differential 2057 N ≈ 151 %).
  - **Denominator 2× too large:** per-wheel shift should be
    `m·a·h/(4·HALF_WHEELBASE)` (axle transfer `m·a·h/WB`, halved per
    wheel); the code divides by `8·HALF_*`, so in isolation the explicit
    term is exactly half the physical axle transfer (measured 527 N/wheel
    vs 1056 N physical axle gain). The two errors partially cancel.
  - **`cg_height` is not a CG height:** `position.y − ground_y` is 0.34 m
    for every clamp-resting car (QA-V06), ~0.4 m otherwise — the SUV's CG
    is higher. (While grounded it is bounded by the ray length, so the
    unbounded-above concern is mostly latent; airborne it is irrelevant
    because loads are zeroed.)
  - **One-frame lag:** frame 0 of hard braking has `normF = baseF`
    (transfer is still 0, stored accel −10.21 m/s² only applies from
    frame 1: front +997 N), i.e. grip distribution trails the pedal by
    1–2 frames (16–33 ms) — small, but it is also what rectifies the
    QA-V01 standstill oscillation.
  - **Gravity leaks into “planar” accel:** with a pitched body the stored
    longitudinal accel includes `g·sin(pitch)` — probe: pitched 0.5 rad
    falling car stores a constant **+4.68 m/s²** longitudinal accel while
    airborne, which is then applied on the landing frame. The stored
    vector is also in last frame's body axes but applied in this frame's
    (error ≈ yaw-rate·dt; negligible except in spins).
  - Per-axis ±30 m/s² clamp allows |a| = 42 m/s² diagonal.
- **Fix:** pick one transfer mechanism. Either (a) delete the explicit
  accel-based term and let contact-patch torque → springs do it (the
  springs alone already reproduce the physical differential in the probe
  above), keeping anti-roll bars; or (b) keep the explicit term, fix the
  denominator to `4·HALF_*`, use a config CG height clamped to
  [0.2, 1.0] m, subtract the gravity projection and zero the stored accel
  while airborne, and clamp the *vector* magnitude. Either way add a
  steady-state test asserting the total front−rear (resp. left−right)
  differential is within ~20 % of `2·m·a·h/WB`, not merely its sign.

### QA-V06 — Medium — Heavy cars rest on the ground clamp at 60–74 % of weight; grip load ≠ support load

- **Where:** spring/damper load 348-363; ground clamp 618-623
  (`position.y < ground_y + 0.34` ⇒ snap up, zero downward velocity);
  chassis vertical force uses *base* loads (357-360) while tire grip uses
  *redistributed* `normal_load` (488, 576-578).
- **Evidence (probe, settled):** default 1550 kg car: total normal load
  15200 N = 100.0 % of weight — a coincidence: equilibrium compression
  `mg/4/k = 0.100 m` puts its origin exactly at the 0.34 clamp height.
  Prologue SUV baseline 2100 kg: **15200 N = 73.8 %** of weight, y pinned
  at 0.340. A 2600 kg parsed-row car: **59.6 %**. (Light 1000 kg car:
  100 % at y = 0.375.) For anything over ~1550 kg the springs at clamp
  height produce `4·0.10·38000 = 15200 N`; the shortfall is silently made
  up by the clamp zeroing `vy` every frame, while brakes/lateral forces
  are computed from the underweight 15200 N.
- **Decoupling:** the vertical force and suspension torque applied to the
  chassis come from pre-transfer base loads (+ unclipped anti-roll
  torque, QA-V07), but grip comes from post-transfer loads. A wheel
  clipped to `normal_load = 0` still pushes the chassis up with its full
  spring force while contributing ~0 grip (grip floor 1 N, line 488);
  conversely a droop-touching wheel with `base_load = 0` can receive
  transfer load and therefore grip it cannot structurally support.
- **Fix:** remove or lower the origin clamp (the equilibrium origin for
  the 2100 kg car, ≈0.30 m, is geometrically valid — mounts/wheels are
  what must not penetrate), or scale suspension stiffness with mass
  (neither `handling_data` nor the SUV baseline maps a stiffness column);
  and recompute the applied suspension force/torque from the final
  distributed loads so support and grip agree. Extend
  `weight_transfer_conserves…` static assertion beyond the one mass
  where it accidentally holds.

### QA-V07 — Medium — Anti-roll saturation leaks load across axles; torque applied before clipping

- **Where:** `handling.rs:383-399` (delta, torque), 417-451
  (global `distribute_loads` + airborne spill), 690-716.
- **Sign verified correct:** with `RIGHT=+X, FORWARD=+Z` (math vec.rs:79-81),
  left compression > right ⇒ `delta>0` (387) adds load to the left wheel
  and a `−Z` (counter-roll) torque pair (397-398) — matching the shipped
  `anti_roll_reduces_body_roll` test. Requiring both wheels grounded
  (386) correctly avoids phantom single-wheel bar forces.
- **Saturation flaw (analytic, exact algorithm):** base loads all 3800 N,
  front delta ±8000 N ⇒ raw [11800, 0, 3800, 3800] (sum 19400 > target
  15200); the proportional residual pass subtracts 4200·slot/19400 ⇒
  **[9245, 0, 2977, 2977]**: the *rear* axle loses 823 N/wheel because of a
  *front* bar, and the front-left wheel carries more than its whole axle's
  static load (7600 N). An anti-roll bar is axle-local; the global
  proportional correction in `distribute_loads` is not.
- The counter-roll torque is also added at full `delta` (397-398) before
  any clipping/spill, so the chassis receives roll moment for force the
  tire load-distribution may have discarded.
- Reachability: default stiffness caps |delta| at 9500·0.22 = 2090 N <
  static 3800 N/wheel, so saturation needs an unloaded inside wheel
  (hard cornering — precisely when the bar matters) or a stiff custom bar
  (the suite's own 150 000 N/m case; probe of that manoeuvre did not clip,
  min normal 1623 N, in 10 s — so this is a latent/extreme-config flaw,
  not an everyday one).
- **Fix:** cap `delta` per axle to the unloading wheel's available load
  before computing torque, and make the residual redistribution
  axle-local (preserve each axle's sum for anti-roll; only the
  longitudinal/lateral transfer terms may move load between axles).

### QA-V08 — Medium — ABS/TC: stable algebraic limiters, inert on shipped cars, blind to handbrake

- **Where:** rates/targets `handling.rs:98-107, 501-553`; `approach`
  747-751.
- **Verified good (probe):** with demand-based targets (505/537) that do
  not depend on the current scale, both controllers are first-order
  stable: strong-brake run has exactly **1 aggregate flag toggle** in
  600 frames, scales settle (front 0.746 / rear 0.252) with slips pinned
  at −1.000 after ~55 frames; TC launch likewise settles near slip 1.0.
  No steady-state oscillation or stuck-at-minimum in these scenarios.
  Transient: frame-0/1 slips reach −1.66…−1.70 (ABS) and +2.03 (TC)
  before the exponential approach catches up — the shipped test's
  “after transient” carve-out (lines 936-938) exists for this.
- **Issues:**
  1. *Not rate limits:* `approach` moves a fraction `rate·dt` of the gap
     (line 747 comment claims “at most rate·dt”): ABS release closes 30 %
     of a step change per 60 Hz frame (60 % at the 30 Hz clamp).
  2. *No hysteresis, no low-speed cut-out:* the flag is a pure
     `raw_slip > 1` comparison on a noisy (lagged-transfer) grip; and ABS
     stays engaged to a standstill — at rest with the 40 kN config it is
     still active with scale 0.45 while the car creeps (QA-V01). Real
     ABS disables below ~5 km/h precisely to avoid this regime.
  3. *Recovery lag:* after release, scales return at apply rates
     5 s⁻¹/4 s⁻¹ — probe: 0.45 → 0.67 after 0.1 s, 0.997 after 1 s;
     re-braking inside that window starts under-braked (mitigated by the
     fast release branch pulling toward target).
  4. *Min-scale + grip floor:* with `grip_limit` floored at 1 N (488) a
     grounded-but-unloaded wheel pins its target at the 0.05 minimum
     (509/541) and reports absurd slips (hundreds) with the aggregate
     flag stuck on; the curve caps the actual force at 0.65 N so this is
     cosmetic, but flags/slip exposed to callers are meaningless there.
  5. *Handbrake bypass:* handbrake force is added after ABS scaling
     (556) and excluded from `brake_slip` (537). Probe (brake+handbrake+
     steer from 15 m/s): rear slips −2.12/−2.84, skid 1.0, yet
     `abs_active=false`, scales 1.0 — service-only slip (0.66) is under
     the threshold while the rears are locked by the handbrake. TC
     symmetrically ignores simultaneous braking; with both pedals floored
     (probe, 40 kN/40 kN) both systems stay active 120/120 frames, fight
     to net slip ≈ 0, and the car creeps at 1.16 km/h.
  6. *Inert on shipped tunings (probe `CARCONFIG`):* default config and
     prologue SUV baseline (mass 2100, brake 12000 ⇒ 3000 N/wheel vs
     ≈6950 N grip, slip 0.43; drive 8200 ⇒ TC slip 0.35) **never engage
     ABS or TC**. Only a parser-max brake (30000 N, `handling_data.rs:69`)
     engages ABS (slip ~1.08); TC engages only at the parser traction
     floor (0.2). The shipped tests use direct configs of 40 000 N —
     *outside* the parser's clamp range — so the feature is validated
     only in a region no shipped car can reach.
- **Fix:** add speed cut-out + hysteresis (engage > 1.15, release < 0.9,
  disable < ~8 km/h); include handbrake demand in the rear-wheel
  lock estimate (or document the bypass in the flag's contract); and
  either tune shipped brake/drive forces into the engaging region or add
  a test that at least documents non-engagement for the prologue SUV.

### QA-V09 — Medium — Drive-bias/drivetrain incoherence silently deletes or inverts drive force

- **Where:** `handling.rs:225-232` (is_driven from drivetrain),
  493-498 (per-wheel fraction via `is_steering` as front proxy:
  total per axle = `drive_force · fraction · 0.5 · 2`).
- **Evidence (probe, first-step implied demands):** AWD+bias 0.4 sums to
  5200 N ✓; **RWD+bias 0.4 (the `Default` bias) delivers 3121 N (60 %)** —
  the front 40 % is allocated to non-driven wheels and vanishes;
  **FWD+bias 0.4 delivers 2081 N (40 %)**. Out-of-range bias is worse:
  AWD+bias 2.0 ⇒ front +5186 N/wheel, rear **−2601 N/wheel counter-thrust**
  (net still ≈5200); bias −1 mirrors it. Two-second speeds confirm
  (RWD+.4: 14.2 km/h vs AWD: 23.7 km/h from identical configs bar layout).
- **Mitigations:** `handling_data::to_config` derives drivetrain *from*
  bias (0⇒RWD, 1⇒FWD, else AWD, `handling_data.rs:184-194`) so the parser
  path is coherent, and the prologue SUV is AWD+0.4. But `HandlingConfig`
  fields are public and `new()` does not normalise (QA-V04); the
  `is_steering`-as-front-axle proxy (493) also breaks silently if rear
  steering is ever added.
- **Fix:** in `new`, clamp bias to [0,1] and derive fractions from the
  drivetrain (RWD ⇒ rear 1.0, FWD ⇒ front 1.0, AWD ⇒ bias split), marking
  driven-ness by axle index, not `is_steering`. Add a conservation test:
  Σ per-wheel drive demand = `drive_force` for every drivetrain.

### QA-V10 — Medium — `dt` clamp: time is created below 1e-4 s and destroyed above 1/30 s

- **Where:** `handling.rs:110-111, 294-299` (`dt.clamp(1e-4, 1/30)` after
  the finite/positive guard; the clamped value drives *everything*,
  including the finite-difference damper (345) and stored accel (626)).
- **Evidence (probe):** one call with dt = 0.1 s and dt = 1.0 s produce
  identical displacement (0.00373 m) — at 10 fps the sim runs at ⅓ speed
  with no catch-up, silently desyncing from every other system using real
  dt. 10 000 calls of dt = 1e-5 (0.1 s wall) advance ~1 s of sim
  (speed 12.07 km/h vs 1.21 km/h for the equivalent 6×1/60) because each
  call is upcast to `MIN_DT`. The shipped test (lines 1062-1080) only
  checks finiteness, not time accounting.
- **Prologue impact: none** — it always passes `FIXED_DT = 1/60`
  (`prologue/src/app.rs:315`, `prologue/src/lib.rs:41`), pacing by
  sleeping to 60 fps (app.rs:761-767), so under load its sim slows
  wall-clock by design and never reaches either clamp.
- **Fix:** replace clamp-and-discard with a substep accumulator (carry
  real elapsed time, step at 1/60 or 1/120), or at minimum drop the
  `MIN_DT` upcast (integrate the given dt; substep internally only when
  dt is large). Document whichever contract remains in `update`'s docs.

### QA-V11 — Low — Finite-difference damper spikes on any position/ground discontinuity

- **Where:** `handling.rs:345-355` (`comp_velocity = Δlength/dt`,
  damper = velocity × 3400/4200, force clamped only below at 0), with the
  airborne reset at 366 feeding the next landing frame.
- **Evidence (probe):** settled car teleported down 0.30 m between frames:
  suspension load 69 560 N/wheel (vs 3800 static), `vy` kicked to
  +2.83 m/s. Same teleport at dt = 1e-4: `suspension_velocity` 3000 m/s,
  load **10.2 MN/wheel** (impulse `c·Δx/m` is dt-independent, so the
  `MIN_DT` clamp does not save it). `ground_y` jumping +5 m: loads
  149 120 N/wheel and the clamp teleports the car to y = 5.34.
- **Prologue likelihood: low** — ground is always y = 0
  (`mission.rs:1000`) and its kerb clamp only touches x/z
  (`vehicles.rs:138-150`). API/test teleports (respawn, streaming pops)
  are the risk.
- **Fix:** compute damper velocity from body motion at the mount
  (`(v + ω×arm)·up_body`) instead of differencing lengths; skip the damper
  on the first grounded frame after an airborne/teleport discontinuity;
  clamp `|comp_velocity|` to a physical range (≈5 m/s) and damper force
  to a multiple of static load.

### QA-V12 — Low — Combined slip: no friction ellipse; lateral clamp ignores configured grip

- **Where:** `handling.rs:564` (longitudinal), 568-578 (lateral viscous
  force clamped to ±1.5·N), 742-745 (`lateral_grip_scale`).
- **Evidence:** instrumented temp-copy probe, low-speed (8 m/s) full-lock
  strong-brake/strong-drive manoeuvres: per-wheel
  `|F_tire|/(N·grip_lon)` reaches **1.03 (braking)** and **1.06
  (driving)** for many consecutive frames (e.g. idx 0: long 3363 N,
  lat 1149 N, N 2495, slip 1.00, lateral vel −4.4 m/s — ellipse utilisation
  ≈1.06). At slip ≤ 1 the lateral scale is 1.0 (full cornering at peak
  longitudinal), so the ellipse is exceeded by construction whenever both
  saturate. Ordinary 20 m/s manoeuvres stayed ≤ 1.00 in the probe.
  Structurally, the ±1.5·N lateral clamp (578) can exceed a parser-minimum
  grip of 0.2 by 7.5×; reaching it needs |v_lat| ≈ 93 m/s through the
  0.08 coefficient, i.e. only via spins/teleports — unreachable in normal
  driving, hence Low.
- **Fix:** after computing both components, scale the pair down if
  `(Fx/(μ_lon·N))² + (Fy/(μ_lat·N))² > 1`, and clamp lateral force by
  `μ_lat·N` (×~1.2 headroom) instead of the hard-coded 1.5.

### QA-V13 — Low — Grip-curve shape: kinked peak, flat tail, unbounded reported slip

- **Where:** `handling.rs:723-745`, constants 88-96.
- **Verified:** value-continuous at the optimum (μ=1 from both sides at
  slip 1) and at slip 2 (0.65); sign-symmetric; tests cover the peak value
  and falloff direction.
- **Issues:** derivative jumps 1 → −0.35 at slip 1 and −0.35 → 0 at slip 2
  (a cusp peak — force is non-monotonic in demanded torque beyond the
  optimum, by design, but no test pins the shape); past slip 2 the force
  is *constant* 0.65·grip while the exposed `slip_ratio` grows without
  bound with demand (probe: −2.84 handbrake+brake; absurd configs give
  hundreds under QA-V08.4), and `lateral_grip_scale` saturates at 0.3 —
  consumers reading `slip_ratio` (HUD/skid/audio) get a number whose
  gravity saturates at 2. `curve(NaN)=+0.65` is covered in QA-V04.
- **Fix:** either smooth the curve (e.g. `μ = s/(1+|s|^p)^(1/p)`-style
  Pacejka-lite with a sliding asymptote) or keep the piecewise shape but
  clamp the *reported* `slip_ratio` to e.g. ±3 and add continuity/
  monotonicity-segment assertions.

### QA-V14 — Low — `handling_data`/prologue integration mismatches

- **Parsed rows replace, not overlay, the SUV baseline.**
  `Mission::build_suv` prefers the parsed config wholesale
  (`prologue/src/mission.rs:273-279`); the parser only maps mass, bias,
  gears, brake, steering lock, traction (`handling_data.rs:177-214`) and
  leaves everything else at `HandlingConfig::default` — so a loaded
  `rancherxl` row silently swaps the baseline's 8200 N drive / 12000 N
  brake / 1.15 lateral grip (`prologue/src/vehicles.rs:48-60`) for
  5200 N drive (unmapped), file×8500 N brake, and file traction for *both*
  grips. Combined with QA-V06, a heavy parsed mass also inherits the
  38 000 N/m default springs.
- **Pursuit cars ignore parsed handling:** `PursuitCar::new` always builds
  `Car::suv` baseline (`prologue/src/vehicles.rs:365-367`) even when the
  player's SUV came from `handling.dat` — pursuer/prey tuning diverges
  exactly when a file is loaded.
- **Fixed physics geometry for every vehicle:** track 1.7 m, wheelbase
  2.7 m, wheel radius 0.34 m (`handling.rs:83-86`) vs the SUV's visual
  2.0 m track / 2.9 m wheelbase / 0.42 m wheels
  (`prologue/src/vehicles.rs:211-215`) — weight-transfer denominators
  (QA-V05) and contact patches are sports-car geometry under an SUV mesh.
- **No reverse exists:** the prologue maps backward input to *brake* only
  (`mission.rs:995-1000`); in the sim, throttle always drives forward
  (QA-V02) and the reverse-gear branch (`handling.rs:657-662`, keyed on
  `speed < −1 km/h`) is reachable only via external velocity edits.
  Probe: from −5 m/s, full throttle accelerates the car *forwards*
  through zero to +17.6 km/h — there is no input that drives backwards.
- **Fix:** overlay parsed fields onto `Car::suv_handling()` instead of
  replacing it; give `PursuitCar` the same handling source as the player
  car; consider adding track/wheelbase/radius/CG-height to
  `HandlingConfig`; implement reverse (brake-at-standstill ⇒ reverse
  demand, or an explicit gear input) in the sim or document its absence.

### QA-V15 — Low — Load-conservation edges and misleading load fields

- **Where:** `handling.rs:417-451` (spill), 690-716 (`distribute_loads`),
  field docs 143-150, 286-290.
- **Verified:** in all grounded probes and shipped tests, total normal
  load equals total base load and `total_load_transfer()` ≈ 0 (e.g.
  anti-roll probe: totN = totB = 15200, lt_sum 0.00). The proportional
  residual correction does converge in one pass for the (zero-sum)
  transfers this caller produces.
- **Exceptions:**
  1. If airborne wheels hold `spill > 0` while grounded loads sum to
     ≤ 1e-6 (428-440), the spill is *dropped*: total normal load falls
     short of base total and `total_load_transfer()` ≠ 0, contradicting
     its doc claim (286-290). Reachable only when transfer clips the
     grounded wheels to ~0 in the same frame — exotic, hence Low.
  2. `distribute_loads` loops 4 passes with a 1e-3 N absolute tolerance
     and no residual assertion (700-713); at parser-max masses (~200 kN
     totals) f32 resolution alone exceeds the tolerance, so the loop
     exits by count, not convergence (harmless here because pass 1 is
     exact for zero-sum input, but fragile if a future caller passes a
     non-zero-sum transfer).
  3. `anti_roll_load` stores the pre-clip `delta` (392-393) while
     `load_transfer` stores the post-clip/post-spill actual; after any
     saturation they disagree with the documented “contribution to
     load_transfer” (149-150) — QA-V07's example: claimed 8000 N, actual
     5445 N.
- **Fix:** handle the `grounded_total ≈ 0` spill case explicitly (assert
  in debug that the residual is < 1 N); store the post-distribution
  anti-roll contribution; scale the tolerance with total load.

---

## Verified-correct (no action)

- **Anti-roll sign** (QA-V07): left/right compression → load and torque
  directions are right under the engine's `+X` right / `+Z` forward
  convention; shipped `anti_roll_reduces_body_roll` and
  `anti_roll_is_zero_on_flat_symmetric_load` are meaningful.
- **Weight-transfer direction** (QA-V05): braking → front, acceleration →
  rear, rightward accel → left (outside) wheels; shipped tests cover all
  three signs. Only magnitude/bookkeeping above are wrong.
- **Load conservation in normal operation** (QA-V15): grounded,
  unsaturated cases conserve to <1 N and never go negative across the
  shipped tests and probes.
- **ABS/TC steady stability** (QA-V08): no oscillation, hunting or
  stuck-at-minimum in sustained strong braking/launch; flags toggle once
  and settle. The exponential `approach` cannot overshoot a fixed target
  (`blend ∈ [0,1]`, line 749).
- **Grip curve continuity** (QA-V13): μ(slip) is continuous at slip 1 and
  at slip 2, peaks at exactly 1.0, and the lateral scale falls off in the
  right direction (locked-demand wheels steer poorly, ABS restores it —
  shipped `abs_keeps_the_car_steerable_while_braking` is a real
  behavioural test, modulo QA-V02's semantics caveat).
- **`dt` guard basics:** NaN/zero/negative `dt` is a no-op and huge `dt`
  cannot explode state (shipped test, lines 1062-1080) — QA-V10/V11 are
  about time accounting and discontinuities, not blow-up.

## Suggested regression tests (in priority order)

1. Standstill: 10 s full brake and handbrake ⇒ no creep, no sign flips
   beyond one frame (QA-V01).
2. Steady braking/corn­ering transfer magnitude vs `2·m·a·h/WB` within
   20 %, including a 2100 kg mass (QA-V05, QA-V06).
3. `set_inputs(NaN, NaN, _, NaN)` ⇒ treated as zero, state stays finite;
   `mass=0` / `gear_count=7` configs rejected or clamped (QA-V04).
4. Σ drive demand = `drive_force` ∀ drivetrain×bias (QA-V09); top speed
   of default & SUV configs < sanity bound (QA-V03).
5. Anti-roll saturation stays within its axle (QA-V07); combined-slip
   ellipse ≤ 1.05 in a scripted hard manoeuvre (QA-V12).
6. ABS/TC engagement matrix over *parser-bounded* configs, asserting the
   intended shipped-car behaviour explicitly (QA-V08).
