# QA Review — Ambient Traffic Simulation (`crates/world/src/population.rs`, commit 4931779)

Read-only adversarial review. No source modified. Probes were run from an external
crate in `%TEMP%\qa-pop-probe` using only the public API of `ow-world`
(`PopulationManager::update` isolation harness: `despawn_radius=100000`,
`max_vehicles/max_pedestrians` set to population size so no spawn/evict interferes).

Baseline test runs:

- `cargo test -p ow-world` — **60 passed, 0 failed** (includes the 9 in-file population tests).
- `cargo test --test world_and_simulation_tests` — **12 passed, 0 failed** (exit 0).

Line numbers refer to `crates/world/src/population.rs` at HEAD (file unchanged since 4931779).

---

## Findings summary

| # | Severity | Title | Key lines |
|---|----------|-------|-----------|
| F1 | **High** | Waypoint transition teleports into the next lane ignoring its leader — overlap, MIN_GAP violation | 410–426 |
| F2 | **High** | Intersection reservation retained by a blocked holder → permanent intersection deadlock/starvation | 768–770, 801–803 |
| F3 | **High** | 180° turn: heading nlerp fixed point pins vehicle at lane start forever | 372–382, 385, 121–129 |
| F4 | Medium | Phantom braking at MIN_GAP: braking-speed formula ignores leader speed | 343–348 |
| F5 | Medium | Lane-transition dead ends (next lane ≤1.5 m, no outgoing lane, zero-length lane) park vehicles forever and block lanes | 416, 428–432, 96–106/302–305 |
| F6 | Medium | Pedestrian in a vehicle lane is passed through (soft avoidance is collinear) | 560–573 |
| F7 | Medium | Waiting vehicle beyond stop line on a short approach lane teleports backward 5 m/frame | 360–364, 388–391 |
| F8 | Medium | `dt = inf` → NaN position (standalone vehicle never recovers); huge finite `dt` advances one lane per step, overshoot discarded | 357, 377, 384–385, 410–426 |
| F9 | Medium-low | One NaN `dt` permanently poisons `PopulationManager::spawn_timer` — spawning stops forever | 721–726 |
| F10 | Medium-low | NaN lane geometry **panics** (`f32::clamp` with NaN bound); no input validation in `add_lane`/`add_node` | 96–106, 312, 217–227 |
| F11 | Medium-low | Head-on pedestrians pass through each other (min centre distance 0.013 m) | 542–558 |
| F12 | Medium-low | Sidewalk-hint direction is bang-bang on `dot≈0` at corners → heading oscillation, ped walks straight through intersection | 635–639, 576–580 |
| F13 | Low | Determinism leak for NaN query points: `find_nearest_lane` result depends on HashMap iteration order | 246–254 |
| F14 | Low | Vehicle spawn annulus check uses pre-clamp point; placed vehicle can spawn outside `spawn_outer_radius` | 887–900, 920–922 |
| F15 | Low | Duplicate entity ids possible (counter never checked against seeded `pub` vectors); ped id consumed on failed spawn | 688, 917–918, 941–943 |
| F16 | Low | Pedestrian “wander” bearing is fixed per ped id forever (identical heading every arrival) | 529–537 |
| F17 | Low | Degenerate lane nearest the spawn candidate suppresses all vehicle spawning | 83–85, 237–258, 886 |
| F18 | Low | Re-adding an existing node via `add_node` wipes its `connected_lane_ids` → vehicles dead-end there | 205–215, 228–230 |

---

## F1 — High — Waypoint transition ignores the next lane’s leader (overlap + gap violation)

**Lines:** 410–434 (transition), teleport placement 423–425, hard clamp 393–400.

`leader_for` correctly computes a cross-waypoint gap (480), and the hard clamp
(394–399) freezes the follower’s progress — but the transition test
`new_progress >= length - WAYPOINT_ARRIVE && may_enter` (411) uses the *stored*
progress, which is already inside the arrival zone, and mid-step it overwrites
`position` with `next_start + next_dir * 0.375 + offset` (423–425) with **no
check of vehicles in the next lane** (intersection downstream-space is only
checked at grant time, 843–854, and only for intersection end nodes; ordinary
waypoints have no check at all).

**Evidence** (probe `cross`, leader held in lane 11, follower 1 m from lane-10 end
at 10 m/s, transition on step 0 in all runs):

```
leader_prog=1 transition_step=0 centre_dist=0.626 bumper_gap=-3.774
leader_prog=3 transition_step=0 centre_dist=2.626 bumper_gap=-1.774
leader_prog=5 transition_step=0 centre_dist=4.626 bumper_gap=0.226   (< MIN_GAP=2)
leader_prog=8 transition_step=0 centre_dist=7.626 bumper_gap=3.226   (ok)
```

Thresholds: bumper overlap when the leader is ≲4.8 m into the next lane,
MIN_GAP violation when ≲6.8 m. The teleport also discards longitudinal
overshoot/lateral error (see F8) and leaves `velocity` pointing along the old
lane for one frame.

**Fix:** gate the transition on next-lane occupancy: compute the nearest vehicle
in the chosen next lane (path distance already available in `leader_for`) and
only transition if the resulting placed progress keeps
gap ≥ MIN_GAP; otherwise hold the vehicle at the lane end (hard-limit style)
until the leader clears. Carry real overshoot
`new_progress - (length - WAYPOINT_ARRIVE)` into the next lane instead of the
constant 0.375.

## F2 — High — Reservation held by a blocked follower deadlocks the intersection

**Lines:** 757–785 (release), 800–803 (grant skip), 768–770.

`release_finished_reservations` keeps a reservation forever while the holder’s
`lane.end_node_id == node_id` (768–770), even if the holder is stopped *behind*
another vehicle on the same approach that does not hold the reservation.
`grant_intersection_right_of_way` then skips the node entirely
(`contains_key` → `continue`, 801–803), so nobody can ever cross. This is
reachable without teleporting if F1 fires on a short approach lane between two
junctions: a vehicle transitions into the short lane ahead of the granted
holder and becomes the de-facto leader.

**Evidence** (probe `holderdeadlock`: lane P → J → L (10 m) → I (intersection) → X;
holder A on L at progress 0.2 gets the grant; vehicle B transitions from P into L):

```
step=0 A lane=11 pos=(0.875,-9.716) speed=5.05 | B lane=11 pos=(0.875,-9.625) speed=5.00 centre_dist=0.091
RESULT after3600 crossed_to_exit=0 A lane=11 speed=0.000 B lane=11 speed=0.000 centre_dist=2.549 bumper=-1.851
```

After 60 s simulated: zero crossings, both vehicles stopped, bumpers overlapping
by 1.85 m, reservation still held by A (behind B). Only despawn-by-player-distance
breaks it.

**Fix:** in `release_finished_reservations`, drop (or transfer) the reservation
when the holder is no longer the nearest-to-stop-line vehicle on its approach
lane; additionally grant only to the front vehicle of each approach queue.
A holder-wait timeout is a weaker backstop. Fixing F1 removes the natural
insertion path, but the retention rule remains fragile for spawns/merges.

## F3 — High — 180° turn is a fixed point of the heading nlerp; vehicle pinned forever

**Lines:** 372–382 (heading lerp), 385 (progress clamp), 121–129 (`choose_next_lane` U-turn fallback).

When the only outgoing lane returns to the current lane’s start node,
`choose_next_lane` falls back to it (124). After the teleport onto that lane,
`velocity` still points along the old direction — exactly opposite the new lane
direction. Linear interpolation toward the exactly-opposite desired heading
stays collinear: `lerp(-d, +d, α)` normalized is `-d` for all α<0.5, forever.
Each frame `new_progress` clamps to 0, so the vehicle never advances.

**Evidence** (probe `uturn`, hairpin lane 11 back to node 1, 1200 steps):

```
transition step=62 pos=(-0.875, 0, 99.625) vel=(0,0,7.64) speed=7.64
RESULT after1200 lane=11 pos=(-0.875, 0, 100.0) vel=(0,0,13.889) speed=13.889
```

Vehicle sits at the lane-start point with `speed=13.889` and velocity +z while
its lane runs −z. Followers on lane 11 see a leader at progress 0 and stack up
behind it (their gaps clamp at their own progress ≥ 0).

The same nlerp fixed point exists for pedestrians (587–597): probe `pedopposite`
(ped at origin, velocity −x, target +20 x) ends at **x=−14.0, distance-to-target
34.0** after 600 steps — walking directly away forever. (In the manager this is
usually broken by sidewalk/separation terms, but a lone ped with an exactly
opposite wander target — or a vehicle in the collinear hairpin — never recovers.)

**Fix:** rotate heading by a signed-angle step (slerp-style) instead of nlerp,
or detect near-opposite headings (`dot < -0.999`) and inject a deterministic
perpendicular turn direction for that step. Also reset `velocity` heading at
lane transition to the new lane direction blended with the old heading.

## F4 — Medium — Phantom braking at exactly MIN_GAP behind a fast leader

**Lines:** 343–348.

```rust
let braking_speed = (2.0 * COMFORT_DECEL * free).sqrt();   // free = gap - MIN_GAP
let following_speed = leader.speed.max(0.0) + free / HEADWAY;
target_speed = target_speed.min(braking_speed).min(following_speed);
```

At gap = MIN_GAP, `free = 0` ⇒ `braking_speed = 0` ⇒ target speed 0 **even if
the leader is cruising at 15 m/s**. The braking curve should be relative to the
leader’s speed: `sqrt(leader_speed² + 2·a·free)`.

**Evidence** (probe `fastleader`: leader and follower both 15 m/s, gap exactly
2.0 m for 360 steps): follower speed falls to **7.03 m/s minimum** while the
leader cruises at 13.89 m/s, and the gap balloons from 2.0 m to **19.8 m** —
a stop-and-go wave injected into every platoon that reaches MIN_GAP.

**Fix:** `braking_speed = (leader.speed.max(0.0).powi(2) + 2.0*COMFORT_DECEL*free).sqrt()`
(and keep `following_speed` as the min). Add a regression test with a fast
leader at MIN_GAP asserting follower speed stays ≳ leader speed − ε.

## F5 — Medium — Transition dead ends park vehicles permanently

**Lines:** 416 (`next_len > WAYPOINT_ARRIVE` gate), 428–432 (dead-end stop),
96–106 + 302–305 (degenerate lane early-return).

Three triggers, same outcome — vehicle stops forever, holding its lane:

1. Next lane length ≤ `WAYPOINT_ARRIVE` (1.5 m) is treated as a dead end.
   Probe `shortnext` (next lane 1.2 m): after 900 steps
   `lane=10 pos=(0.875,0,99.28) speed=0` — never enters lane 11/12.
2. No outgoing lane at the end node: probe `deadend` (3-vehicle queue at a
   dead-end lane): after 3600 steps all stopped
   (`z = 300.0 / 293.6 / 287.2`, speed 0) and **moved = 0.0 m in the next 600
   frames**. While the player stays nearby, the queue never recycles.
3. Current lane length ≤ 1e-3: `lane_frame` returns `None`, `step` returns
   before any transition. Probe `zerolane`: after 300 steps
   `pos=(0,0,0) speed=10.0 vel=(0,0,10)` — frozen with stale velocity; it also
   blocks `leader_for` followers on the same lane the same way.

Note the dead-end queue itself validates same-lane following: gaps are exactly
6.4 m centre-to-centre = MIN_GAP + VEHICLE_LENGTH (see §6).

**Fix:** (a) allow transition into lanes of any positive length, carrying
overshoot; (b) when a vehicle reaches a true dead end, have `PopulationManager`
despawn/recycle it (or U-turn via a generated return lane) instead of parking
it indefinitely; (c) skip degenerate lanes in `choose_next_lane` /
`find_nearest_lane` and treat a vehicle on a degenerate lane by advancing it to
the next valid lane.

## F6 — Medium — Pedestrian in a vehicle lane is passed through

**Lines:** 560–573 (vehicle avoidance); also ped spawn clearance ignores
vehicles (959–962).

Avoidance adds `away/distance · strength · 3.0` to the desired heading. When the
ped is directly ahead of the vehicle walking the same way, `away` is purely
longitudinal — identical to the wander direction — so there is **no lateral
component at all**, and the sidewalk term (slope ≤0.266 lateral, 576–580) is
two orders of magnitude below the longitudinal terms before normalization.

**Evidence** (probe `pedinlane`: vehicle at 25 m/s behind a ped walking at
1.4 m/s in the same lane line):

```
vehicle_overtook_ped step=76 veh=(0.875,0,32.08) ped=(1.047,0,31.79) centre_dist=0.342
RESULT ped_in_lane min_centre=0.194 ped_at_min=(1.042,0,31.765) veh_at_min=(0.875,0,31.667)
```

Minimum centre distance **0.194 m** — the vehicle passes through the ped.
(By contrast, probe `pedvehicle` — ped crossing perpendicular — did sidestep:
min centre distance 2.037 m, lateral offset 2.029 m at closest approach, i.e.
beside the vehicle, not inside it. The failure is the collinear case.)

**Fix:** add a perpendicular escape component for vehicle avoidance (project
`away` perpendicular to the vehicle’s heading; if the longitudinal case
dominates, sidestep deterministically by ped id), and/or apply a hard
minimum-separation projection for peds as vehicles have in F1’s clamp.

## F7 — Medium — Waiting vehicle beyond the stop line teleports backward

**Lines:** 360–364 (`hard_limit`), 388–391 (hard stop clamp).

For a non-holder, `hard_limit = stop_line = max(length − 6, 0)`. If the vehicle
is already past that (short approach lane, spawn/merge at progress > stop line),
each step sets `new_progress = hard_limit` and `speed = 0` — snapping the
vehicle backward in one frame regardless of distance.

**Evidence** (probe `snapback`: 10 m approach lane, waiter at progress 9,
downstream blocked so no grant):

```
RESULT waiter_before=(0.875,0,-1.0) after_1_frame=(0.875,0,-6.0) jump=5.000m speed=0.000
```

**Fix:** never move a vehicle backward to satisfy the stop line:
`effective_limit = hard_limit.max(progress.min(length))` for the longitudinal
clamp (vehicle already inside simply stops where it is), keeping the aim point
logic unchanged.

## F8 — Medium — Numeric hazards from large / infinite `dt`

**Lines:** 301 (`dt.max(0.0)` only), 357, 377, 384–385, 410–426.

- `dt = inf` (standalone `AmbientVehicle::update`): `heading * (speed * inf)`
  produces NaN in zero components (`0 * inf`), progress/lateral become NaN,
  position is NaN forever. Probe `hugedt`:
  `dt=inf -> pos=(NaN,NaN,NaN) finite=false` (velocity/speed fields remain
  stale-finite). Inside `PopulationManager` the NaN vehicle is dropped by the
  despawn retain on the same frame (`<=` is false for NaN), but for one frame
  it participates in `leader_for`/`lane_has_space` (NaN distances silently
  block grants).
- Huge finite `dt` (10 s, 60 s, 1e30): all produce the *identical* result —
  the vehicle advances exactly one lane and teleports to `next_start + 0.375`,
  discarding up to `speed·dt` of travel (probe `hugedt` dt=10/60/1e30 →
  `lane=11 pos=(0.875,0,120.375)`). A hitch therefore tunnels/skips
  intersections and downstream-space checks.

**Fix:** sanitize at the API/manager boundary (`dt` non-finite or ≤0 ⇒ 0) and
substep internally so no step exceeds ~50 ms of simulation; or clamp `dt` to a
documented maximum. Never let non-finite values reach `position`.

## F9 — Medium-low — NaN `dt` permanently disables spawning

**Lines:** 721–726. `spawn_timer += dt` uses raw `dt`, unlike vehicle/ped steps
which clamp with `.max(0.0)` (301, 527). One NaN frame makes the timer NaN;
`NaN >= 1.0` is false forever.

**Evidence** (probe `nanpoison`, 30 normal frames → optional 1 NaN frame → 600
normal frames, straight network):

```
poison=false vehicles=4 peds=5
poison=true  vehicles=0 peds=0
```

**Fix:** sanitize `dt` once at the top of `PopulationManager::update`
(finite-and-positive check shared by all subsystems) and subtract the interval
(`spawn_timer -= 1.0`) instead of resetting to 0, which also drops the
overshoot on long frames.

## F10 — Medium-low — NaN geometry panics; road inputs are unvalidated

**Lines:** 96–106 (`lane_frame`: `length <= 1e-3` is false for NaN, so a NaN
length flows through), 312/447/819 (`.clamp(0.0, length)` panics when the bound
is NaN), 205–231 (`add_node`/`add_lane` accept NaN positions, NaN/negative
widths, NaN/huge speed limits without sanitizing).

**Evidence** (probe `nanlane`: one node at NaN x, vehicle on its lane,
`PopulationManager::update` under `catch_unwind`):
`RESULT nan_node_lane_update_panicked=true`.

**Fix:** in `lane_frame`, require `length.is_finite() && length > 1e-3`
(→ degenerate handling per F5 instead of panic); sanitize in
`add_node`/`add_lane` (reject or clamp non-finite position/speed/width);
guard `find_nearest_lane`/`sidewalk_hint` against non-finite query points
(see F13). NaN `dt` on a standalone vehicle is already safe (`max(0.0)` → 0,
verified) — the holes are geometry and the manager timer (F9).

## F11 — Medium-low — Head-on pedestrians pass through each other

**Lines:** 542–558, escape uses `deterministic_escape` (137–140) only when
`distance <= 1e-3`.

Head-on, the separation vector is collinear with both wander directions, so the
desired headings just flip through each other; the exact-overlap escape is
essentially never triggered because closing speed (2×1.4 m/s × dt) jumps over
the 1e-3 threshold.

**Evidence** (probe `pedheadon`: two peds at x=∓5 walking at each other):

```
RESULT headon min_dist=0.013 pedA_reversals=0 ...
```

Minimum centre distance **0.013 m** — coincident pass-through with zero
reversals (they never even turn). Note the non-collinear case works: probe
`pedoverlap` scanned consecutive-id pairs at exact overlap; worst pair was
1.92 m apart after 120 steps (equilibrium ≈ separation radius). The latent
weakness in `deterministic_escape` (137–140) is that the two sides’ escape
directions are not antisymmetric — `angle` depends on own id and the *other’s
index in the Vec*, not on the pair — but empirically the position-difference
vector takes over once separation exceeds 1e-3, so ordinary overlaps do disperse.

**Fix:** when relative heading is opposing and distance < separation radius,
add a perpendicular sidestep whose sign is a symmetric function of the pair
(e.g. derived from the lower/higher id), and widen the exact-overlap escape
threshold to a fraction of a frame’s closing distance.

## F12 — Medium-low — Sidewalk hint direction bang-bang at lane ends / corners

**Lines:** 635–639 (direction sign from `dot(target−pos, lane_dir) >= 0`),
576–580 (weight 1.2 applied at full strength).

At a corner the ped’s target is perpendicular to the crossing lane, so the dot
sign is decided by sub-millimetre x jitter. The full-weight direction term
therefore flips sign frame-to-frame, the lateral heading oscillates, net
lateral motion cancels, and the ped walks straight across the intersection
instead of following the sidewalk around the corner.

**Evidence** (probe `pedcorner2`, ped at (2.65, 0, 99) → target (2.65, 0, 150)
past an intersection with a +x exit lane):

```
step=0   vel=( 0.081,0,1.398)
step=30  vel=(-0.087,0,1.397)
step=60  vel=( 0.036,0,1.400)
step=90  vel=( 0.041,0,1.399)
step=150 vel=(-0.101,0,1.396)   x stays 2.65 throughout
```

Probe `pedcorner` (3600 steps): `x_range=[2.63,2.65]`, zero z-reversals, final
(2.646, 0, 143.98) — it crosses the exit lane’s path at x=2.65 rather than
turning onto the corner sidewalk. The same snap exists at plain lane ends:
`progress` clamps to the end point (623), so the hint point stops advancing and
pulls the ped back toward the endpoint while the direction term pushes
forward — a soft trap that only the wander term overcomes.

**Fix:** choose the hint direction from the ped’s *heading* with hysteresis
(keep the previous sign unless `|dot|` exceeds a deadband), or scale the
direction term by alignment `|dot|/(|target−pos|·1)` so perpendicular targets
get ~no directional pull instead of a coin-flip ±1.2.

## F13 — Low — NaN nearest-lane query is HashMap-order dependent

**Lines:** 246–254. With a NaN point (or NaN node positions), every
`dist_sq` is NaN; both `<` and `==` comparisons are false, so the first lane
iterated wins — and `RoadNetwork::lanes` is a `HashMap` with per-instance
random state.

**Evidence** (probe `nannearest`, 10 freshly-built identical networks, NaN point):

```
RESULT nan_point_nearest_lane_ids_over_10_fresh_maps=[Some(10),Some(10),Some(20),Some(10),Some(30),Some(20),Some(30),Some(20),Some(30),Some(10)]
RESULT finite_exact_tie_point_x25 nearest=Some(10)   (lowest-id tie-break works for finite ties)
```

Finite-input determinism is otherwise sound (see §6): grants sort node ids
(791–798) and candidates by (distance, id) (832), `choose_next_lane` sorts and
dedups (114–115), leaders/pedestrians iterate Vecs, and the cross-process
fingerprint matched bit-for-bit (§6).

**Fix:** early-return `None` for non-finite points and skip lanes whose
computed distance is non-finite in `find_nearest_lane`.

## F14 — Low — Spawn annulus violated by the length−6 progress clamp

**Lines:** 887–891 (annulus checked on segment-closest point), 898–900
(progress clamped to `length−6`), 920–922 (placed position).

When the candidate point lies past the lane end, “closest” is the endpoint
(pass), but the vehicle is placed 6 m back along the lane — never rechecked.

**Evidence** (probe `spawnannulus`: config inner 90 / outer 101, lane ending
100 m from player, spawn captured at the spawn instant):

```
RESULT at_spawn_instant pos=(0.875,0,194.0) dist_from_player=106.004 outer=101 lane=10
```

**Fix:** perform the annulus test on the final placed position (after clamp
and lane offset), not on the pre-clamp closest point.

## F15 — Low — Entity id invariants are not enforced

**Lines:** 675, 688 (`next_entity_id` starts at 1000, never scanned against
existing ids), 917–918 (vehicle id taken without collision check),
941–943 (pedestrian id incremented **before** the clearance test).

**Evidence** (probe `dupids`: pre-seed a vehicle with id 1000 — the next spawn
id — then let the manager spawn):

```
RESULT vehicle_ids=[1000, 1000, 1001] duplicates=1
```

Duplicate ids break assumptions elsewhere (reservation holder lookup
`vehicles.iter().find(|v| v.id == …)`, 762, returns the first match).
Separately, a blocked ped spawn burns an id each attempt (941–943 vs the ped
clearance test at 959–963), producing gaps — harmless but asymmetric with
vehicles. In-tree tests seed ids 1..99 and so never collide; any external
seeding via the `pub vehicles/pedestrians` vecs can.

**Fix:** assign ids via max(counter, max existing id + 1) or assert uniqueness
on spawn; move the ped id increment after the clearance test, mirroring vehicles.

## F16 — Low — Pedestrian wander bearing is constant per ped

**Lines:** 529–537. On arrival the new target direction is
`(id·1.618·π)` — the same angle every time for a given ped.

**Evidence** (probe `wander`, ped id 7, five forced arrivals):

```
RESULT wander_bearings_deg=[-148.6801, -148.6801, -148.6801, -148.6801, -148.6801]
```

Every ped walks one fixed compass bearing hop-by-hop indefinitely (until
sidewalk/separation deflects it, or despawn). Not a crash, but “wander” is a
straight line.

**Fix:** vary the angle by arrival count (add a counter field) or hash
`(id, position)` so successive targets differ deterministically.

## F17 — Low — Degenerate lane at the spawn candidate suppresses spawning

**Lines:** 886 (spawn requires `lane_frame`), 83–85/237–258 (`find_nearest_lane`
 happily returns a zero-length lane whose closest point is its endpoint).

**Evidence** (probe `zerospawn`: degenerate lane exactly at the spawn
candidate point, real lane 30 m away):

```
RESULT degen=false vehicles_spawned=3
RESULT degen=true  vehicles_spawned=0
```

**Fix:** skip lanes with `lane_frame == None` inside `find_nearest_lane`
(or try the next-nearest lane on failure in `attempt_spawn`).

## F18 — Low — `add_node` on an existing id wipes outgoing-lane registrations

**Lines:** 205–215 (`insert` a fresh `RoadNode` with empty
`connected_lane_ids`), 228–230 (registration only happens in `add_lane`).

**Evidence** (probe `addnodewipe`: build nodes+lanes, re-add node 2 with the
same position, drive a vehicle at it):

```
RESULT after_node_readd lane=10 pos=(0.875,0,99.278) speed=0.000
```

Vehicle dead-ends at node 2 although lane 11 (2→3) exists. Also, a lane added
before its start node is silently never registered.

**Fix:** `add_node` should preserve the existing `connected_lane_ids` when
the id already exists (entry API), and `choose_next_lane` could fall back to
scanning lanes by `start_node_id` instead of trusting the cached vec.

---

## §6 — Verified sound (no finding)

- **Same-lane car following invariant.** Repo test (3000 steps, faster follower)
  passes; probe `deadend` queue settled at exactly 300.0/293.6/287.2 m
  (6.4 m = 4.4 + 2.0) and stayed. The hard clamp (393–400) works within a lane;
  failures are at lane boundaries (F1).
- **Lateral lane-keeping cannot overshoot.** Correction factor is clamped to
  [0,1] (404–405), so lateral error decays monotonically at any speed/`dt`;
  the high-speed risk present in the code is the F1/F8 teleport, not lateral
  oscillation. Sharp 90° probe (`sharpturn`, 200 km/h limit) showed no lateral
  sign overshoot; the transition frame jump was 1.208 m (≈5 frames of travel
  at 13.9 m/s, ≈1.3 frames at 55 m/s) — cosmetic snap, folded into F1.
- **Intersection grant/release in the normal flow.** Downstream-space gate
  works (probe `snapback`’s waiter is correctly denied while the exit is
  blocked); a removed holder’s waiter crossed 103 steps later
  (probe `grantrelease`: `waypoint_crossed_after_removal_step=Some(103)`,
  lane 21). Repo’s 4-way, 10 000-step deadlock/occupancy test passes.
  Starvation in a finite stream is bounded: a waiting vehicle sits at
  distance 6.0 (stop line), the minimum possible, so with id tie-break it
  wins once the finite set of lower-id vehicles ahead of it has drained.
- **Finite-input determinism.** Probe `determinism` fingerprint
  (`c309fccfce08f713`, bit patterns of pos/speed/lane for 8 vehicles after
  900 steps incl. spawns) was **identical across two separate processes**.
  HashMap iteration does not leak into results for finite inputs: node ids
  sorted before granting (791–798), candidates sorted by (distance, id) (832),
  next-lane choice sorted/deduped (114–115), exact-distance ties in
  `find_nearest_lane` broken by lane id (249). The seeded in-tree replay test
  compares two runs in one process only — cross-process was verified here.
- **Bounded population via `update`.** Spawn only below capacity (876, 941),
  despawn retain then distance eviction precede spawning (700–719), so counts
  respect `max_*` after every `update` (repo long-drive test, 6000 frames).
  Reservation entries for despawned holders are dropped on the next
  `update_vehicles` (757–764) — bounded by the number of intersection nodes,
  no leak. (Direct pushes into the `pub` vecs bypass this, hence F15.)
- **Pedestrian exact-overlap separation (non-collinear)** disperses reliably
  (probe `pedoverlap`: worst consecutive pair 1.92 m after 120 steps); the
  failure mode is the collinear/head-on geometry (F11), plus in-lane vehicle
  case (F6).
- **NaN `dt` on standalone vehicles/peds is a safe no-op** (`dt.max(0.0)` → 0;
  probe `hugedt` dt=NaN unchanged). Negative `dt` likewise clamps to 0 in the
  steppers (only the manager spawn timer is exposed, F9).

## §7 — Test coverage gaps in-tree (population.rs tests, 989–1412)

The 9 existing tests pass but leave the probed edges uncovered: car-following
is tested only same-lane/straight/constant leader speeds (no MIN_GAP start,
no cross-waypoint platoon, no leader-stop transient beyond the dead-end…
in-tree none); intersection test uses 100 m lanes at ~10 m/s symmetric load
(no short approach lanes, no merge-into-approach, no downstream-blocked-then-
clears); determinism test replays twice in one process and fingerprints only
id/pos.x/pos.z/lane (not speed, reservations, or spawns) — cross-process
replay unverified in-tree; no tests for `dt` extremes (0/negative/huge/NaN/inf),
zero/short/degenerate lanes, hairpins, head-on peds, ped-vs-vehicle pass-through,
spawn-annulus placement after clamping, or duplicate-id seeding. Each finding
above names the regression test that would pin it.

Root `world_and_simulation_tests` (12 tests, incl. `road_network_traffic_and_ambient_spawning`) passes, but exercises only the happy path above.

---

*Reproduction: probe crate at `%TEMP%\qa-pop-probe` (`cargo run -- <scenario>`:
fastleader, cross, holderdeadlock, uturn, pedopposite, pedinlane, pedheadon,
pedcorner2, shortnext, zerolane, deadend, snapback, hugedt, nanpoison, nanlane,
nannearest, determinism, spawnannulus, dupids, zerospawn, addnodewipe, wander,
pedoverlap, pedvehicle, grantrelease, sharpturn, velmismatch). All probes use
only public API; none required source changes.*
