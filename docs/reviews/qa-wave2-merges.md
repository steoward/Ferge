# QA wave-2 merge review — `9702a27..6ab91df`

Read-only review of the 19 commits merged since `9702a27` (docs-only
`3957221` skipped). HEAD reviewed: `6ab91df`. Line numbers cite HEAD;
where the working tree was dirty (other agents' uncommitted work), lines
were taken from `git show HEAD:<path>`.

Risky commits were read in full diff plus surrounding code: `a7109ce`
(rasterizer Drop-guard / non-finite), `f1f3552` (mission checkpoint /
trigger), `b87e440` (YCD error surface), `6ab91df` (PTFX phases),
`aee0af8` (HUD dt). The remaining source commits (`90bc65a`, `7443854`,
`8d49bb7`, `d4b69e6`, `8cfc977`, `596775a`, `f3795cb`, `cf07146`,
`b886f03`, `ca0e581`, `a344530`, `ca85487`, `300724c`) were diff-reviewed
with targeted follow-up reads.

## Counts

| Severity | Count |
|---|---|
| High | 0 |
| Medium | 4 |
| Low | 10 |

Top 3: F1 (PTFX true-curve demotion), F2 (rasterizer overflow past the
non-finite guard), F3 (checkpoint weapon stats inherited across a save
load).

## Findings

### F1 — Medium — PTFX anchoring can now reject the true curve (`6ab91df`)

- Where: `crates/asset/src/ptfx.rs:409-418` (scalar ranges built from a
  global scan), `:899-931` (ranking), `:831-836` (`overlaps_any`).
- Evidence: a candidate is demoted below *every* clean candidate if it
  overlaps a detected scalar run by even one byte (`overlaps_any` is
  boolean, no coverage threshold), and scalar ranges come from
  `scan_keyframe_runs_with_offsets` over the whole image — which steps
  by 4 bytes and therefore also fires *inside* vector records.
  Constructed input: `velocity` name at 0 (name_end 9), true 3-component
  curve at offset 12 with records
  `(0,0,1,0.3) (0.5,0.8,2,1) (1,1.2,3,1.4) (1.5,1.6,4,1.8)`.
  The scalar scan at offset 16 reads pairs
  `(0,1) (0.3,0.5) (0.8,2) (1,1) (1.2,3) (1.4,1.5) (1.6,4) (1.8,0)` —
  a valid run — giving range `16..80`, which overlaps the true curve
  `12..76`. A later plausible run at offset 80 (phase 3, same anchor
  window) is clean, so `(false, 80) < (true, 12)` and the later run
  wins. Pre-commit ranking was earliest-offset, so the true curve won.
  The same trigger needs only a ≥4-byte overlap: a scalar channel
  legitimately packed right after a vector curve in one rule can start
  a scalar run inside the vector's last record (component value 0.0)
  and demote the whole curve.
- Fix: demote only when the scalar interpretation actually starts at or
  before the candidate (or covers a substantial fraction of it), e.g.
  treat as colliding only if `scalar_start <= cursor` and overlap
  length > one record. An anchored candidate is stronger evidence than
  an unanchored 4-byte-stepped scan hit that begins inside it.

### F2 — Medium — non-finite guard is bypassed by overflow to infinity (`a7109ce`)

- Where: `crates/render/src/rasterizer.rs:953-955` (finite-screen
  guard), `:957-958` (area), `:1201-1208` (`inv_w`/depth),
  `:1214-1264` (depth write), `:1303-1309` (wireframe walk).
- Evidence: the guard only rejects non-finite *screen coordinates*.
  Finite-but-huge projections pass it and overflow downstream.
  Concrete input (8×8 target, `DepthTest::Always`): a triangle with
  `clip=(1e17,0,0,0.001)` plus two normal vertices. `w >= 0.001`
  passes clipping, screen x ≈ 4e20 (finite, guard passes), then
  `area ≈ 1.6e41 = inf`, `inv_area = 0`, edge functions become `±inf`,
  lambdas are `inf * 0 = NaN`. At `:1201`, `if inv_w <= 0.0` is false
  for NaN, so execution reaches the fused depth test: `Always` passes,
  and `:1263` writes NaN depth (and a black NaN-cast colour at
  `:1260`) — exactly the depth poisoning the commit set out to prevent,
  now via overflow instead of division by zero. The new extreme test
  only reaches screen ≈ 1e7 (`1e4 / 1e-3`), area ≈ 1e14, far from
  overflow. Secondary: wireframe mode casts the same coordinates to
  `i32` (saturating to ±2.1e9) and Bresenham-walks ~2e9 steps per edge
  (`:1307-1309`) — a hang on the same input class; the test suite
  explicitly avoids wireframe for extreme vertices, production does
  not.
- Fix: after computing area/inv_w/depth, reject non-finite values:
  require `area.is_finite() && inv_area.is_finite()`, change
  `:1201` to `if !(inv_w > 0.0) { continue }`, and skip writing when
  `!depth.is_finite()`. Bound or clip the wireframe walk to the
  framebuffer before iterating.

### F3 — Medium — checkpoint weapon stats leak across a save load (`f1f3552`)

- Where: `prologue/src/mission.rs:435` (capture),
  `:485` (restore); `prologue/src/app.rs:1102-1104` (`apply_save`),
  `:1317-1325` (`SaveProgress` — no shots fields), `:1408`
  (`checkpoint_from_save`).
- Evidence: the commit stores shootout stats beside the checkpoint
  (`checkpoint_shots`), captured only inside `save_checkpoint`. The
  save-load path replaces `mission.checkpoint` with
  `checkpoint_from_save(save)` and calls `restart_from_checkpoint`,
  which restores `checkpoint_shots` — but nothing on that path updates
  it, and `SaveGame`/`SaveProgress` carry no shots at all. Sequence:
  fire 12 shots / 9 hits in the current mission, quick-load an older
  save → the loaded mission starts with accuracy 9/12 inherited from
  the *previous* mission, and `enter_stage` (called by the restart)
  immediately re-captures those stale values into `checkpoint_shots`,
  making them permanent for every later checkpoint. The Passed screen
  then reports another mission's accuracy. (Pre-commit behaviour
  reset stats to 0 on load; the commit fixes the checkpoint path but
  makes the load path actively wrong instead of merely lossy.)
- Fix: store shots in `Checkpoint` itself (captured in
  `save_checkpoint`, zero/defaulted in `checkpoint_from_save`), or at
  minimum reset `checkpoint_shots = (0, 0)` in `apply_save` via a
  small `Mission` setter. Add a load-path test beside
  `checkpoint_restart_keeps_shooting_statistics`.

### F4 — Medium — RPF reader position desyncs after an I/O error (`8cfc977`)

- Where: `crates/asset/src/rpf.rs:698-722` (`seek_to`), `:734-740`
  (`read_payload`), `:905-908` (resource read), `:947-949`
  (`stream_entry_raw`).
- Evidence: `pos` is the archive's idea of the reader's physical
  cursor, but it is only advanced on success paths. If `read_exact`
  fails part-way (truncated file, network FS error), the underlying
  reader has already consumed the partial bytes while `pos` still
  points at the entry start. The next `seek_to` then either no-ops
  (target == stale `pos`, reads mid-entry bytes as if they were the
  payload) or reads-and-discards a short forward gap from the wrong
  physical position and sets `pos = target` — silently returning
  shifted bytes for subsequent entries until an absolute seek happens
  to resync. Same shape in `stream_entry_raw`: a `write_all` failure
  after a chunk was read leaves `pos` a chunk behind the cursor.
- Fix: on any error from the read/seek helpers, invalidate the tracked
  position (`self.pos = u64::MAX`) before propagating, so the next
  `seek_to` always takes the absolute-seek branch. One-line guard per
  error path (`map_err` tap or explicit match).

### F5 — Low — YCD first-error preference masks the count mismatch (`b87e440`)

- Where: `crates/asset/src/ycd.rs:289-300` (record first candidate
  error drilled from any vftable-bearing scan hit), `:319-322`
  (early bail), `:325-327` (final gate).
- Evidence: parsing still fails either way, but the returned error is
  now the first *phantom* candidate's error whenever the count does
  not resolve — including when clips were recovered. Concrete input
  from the commit's own test helpers: `roof_image()` (1 genuine clip,
  declared count 1) plus the phantom bad-name entry from
  `parse_prefers_a_resolved_count_over_a_phantom_error`, with the
  declared count bytes changed to 2 → recovered = 1, genuine cause is
  `ClipCountMismatch { recovered: 1, count8: 2, .. }`, but `parse`
  returns the phantom's `BadClipNameEncoding`. The recovered/clip-count
  information a maintainer needs to distinguish "missing genuine clip"
  from "extra phantom" is lost. No production caller matches on the
  variant (only tests), hence Low.
- Fix: prefer the clip error only when no clip was accepted
  (`clips.is_empty()`), or carry both in a new variant. Keep
  `ClipCountMismatch` whenever `clips.len() > max_declared`.

### F6 — Low — zero-size shadow tolerance fixed only for cube maps (`7443854`)

- Where (HEAD): `crates/render/src/deferred.rs:268` and `:275-276`
  (`ShadowMap::is_lit`), `:304` and `:307`
  (`ShadowMap::directional_factor`). Fixed site for comparison:
  `:388-390` (cube `is_lit`).
- Evidence: the commit's rationale is that `ShadowMap::size` is
  public, so a hand-built zero-size map must degrade to "lit" instead
  of panicking. The two single-map samplers still panic on exactly
  that input: `is_lit` computes `last = size as i32 - 1 = -1` and
  calls `.clamp(0, -1)` (panics, min > max); `directional_factor`
  calls `.clamp(0.0, size - 1.0)` = `.clamp(0.0, -1.0)` (panics). Both
  are reachable with the default identity `light_view_proj` (a world
  point projecting to u=v=0.5 takes the Some branch). Internal
  production maps are built via `new`/`ensure_size` (≥1), so this is
  library-API robustness only.
- Fix: apply the same `saturating_sub(1)` treatment at `:268` and
  `:304/:307`, letting the guarded `get` return 1.0 (lit), plus a
  zero-size test mirroring `cube_shadow_tolerates_a_hand_built_zero_size_face`.

### F7 — Low — camera recoil invariant breaks across vehicle/cutscene (`f1f3552`)

- Where: `prologue/src/mission.rs:1395-1398` (early return),
  `:1422-1428` (`apply_queued_aim_reset`).
- Evidence: `apply_recoil`'s vehicle/cutscene branch sets
  `applied_recoil = (pitch, yaw)` (spring total) but leaves
  `camera_recoil` frozen at its last aim-mode value, so the documented
  invariant ("part of `applied_recoil` that actually reached the
  camera") silently stops holding: after a vehicle/cutscene interval
  the spring decays in `applied_recoil` while the punch remains booked
  in `camera_recoil` and physically in the dormant `camera.pitch`
  field. `apply_queued_aim_reset` then subtracts that stale amount
  from whatever mode's camera runs the next update. In the current
  mission flow the harm is mostly latent (firing only happens in the
  shootout; the truck exit is one-way; a restart subtracts the punch
  from the still-persisting pitch field, which happens to be correct),
  but the accounting is unsound for any future exit-to-aim-camera path
  and for cutscenes entered with recoil outstanding.
- Fix: on the vehicle/cutscene branch, also reconcile
  `camera_recoil` (e.g. zero it and book the discarded spring delta
  into `applied_recoil` only), or clear both trackers when the aim
  camera regains ownership. Document which mode transitions preserve
  the pitch field.

### F8 — Low — HUD animations age during pause; dt consumed on undrawn frames (`aee0af8`)

- Where: `prologue/src/app.rs:479` (mission gated on menu),
  `:505` (unconditional `feed_hud_extras`), `:770-778` (dt zeroed after
  every draw); `prologue/src/hud.rs:1276-1278` (early return),
  `:1312-1315` (ageing in draw).
- Evidence: two consumption defects. (1) `feed_hud_extras` runs at the
  end of every `simulate` step even while the pause menu is open and
  the mission is frozen, and `present` keeps drawing (and consuming
  dt) behind the pause screen — so hit markers, the damage vignette
  and the wanted pulse expire in wall-clock time while simulation time
  is stopped. Pause right after a shot and the marker is gone on
  resume. (2) `draw_overlays` zeroes `hud_extras.dt` unconditionally,
  but `draw_with_extras` returns early on a zero/non-finite viewport
  (`hud.rs:1276`) without ageing anything — accumulated dt (up to the
  0.25 s clamp) is silently discarded on minimized/zero-size frames.
- Fix: gate the feed (or the ageing) on `!menu.open`, matching the
  mission gate at `:479`; and only zero `dt` when the draw actually
  aged the widgets (return a bool from `draw_with_extras`, or check
  the viewport in `draw_overlays` before consuming).

### F9 — Low — sub-frame tap latching loses modified chords (`596775a`)

- Where: `crates/input/src/input_system.rs:513` (`modifiers_match`),
  `:531` (`keyboard_key_state`), `:646` (`binding_state`).
- Evidence: `binding_state` gates the whole binding on
  `modifiers_match`, which reads *current* key state. A sub-frame
  chord tap (press Ctrl+Space, release both, between updates) leaves
  `pending_tap[Space]` set, but at the next update Ctrl is already up,
  so the binding returns `None`; the device snapshot then synthesizes
  `prev_keys` from the tap and clears it — the tap is consumed without
  ever being reported, despite latching being on. Unmodified taps work
  (covered by the new tests); chords do not.
- Fix: treat a pending tap as satisfying the modifier check for that
  frame (e.g. pass the tap state into `modifiers_match` via
  `pending_tap`/`prev_keys`), or evaluate modifiers against the
  synthesized previous snapshot when latching.

### F10 — Low — heightfield ray barycentric tolerance is uncapped (`f3795cb`)

- Where: `crates/physics/src/heightfield.rs:287-289`
  (`rounding`/`bary_epsilon`), `:684-689` (acceptance test).
- Evidence: `bary_epsilon = 1e-5 + 2 * rounding / cell_size` with
  `rounding = world_scale * EPSILON * 4`. At world offset 1e7 with
  cell size 0.1, `rounding ≈ 4.8` and `bary_epsilon ≈ 95` — the
  acceptance range `-95..=96` accepts plane intersections arbitrarily
  far outside the triangle, including hits whose `t` lies outside the
  traversed cell segment. The DDA only checks cells the ray passes
  through, so a ray crossing a cell corner can register a hit on that
  cell's triangle extension at a bogus distance. The added far-edge
  tests stop at offset 1e4 (≈0.095 tolerance at cell 0.1), where the
  effect is still bounded by the cell. F32 world coordinates at 1e7
  are already ULP-quantized to whole cells, hence Low.
- Fix: cap `bary_epsilon` (e.g. at 0.05–0.25) and/or reject hits whose
  point falls outside the cell's XZ bounds by more than the rounding
  allowance.

### F11 — Low — substep pre-scan is O(n²) in exactly the scenes it targets (`f3795cb`)

- Where: `crates/physics/src/world.rs:237-290` (`needed_substeps`),
  pre-filter at `:256-258`, inner scan at `:278`.
- Evidence: the pre-filter skips a mover only when
  `speed * dt / global_min <= base`, where `global_min` includes the
  thinnest collider *anywhere* in the world. One distant 1 mm
  decorative collider makes the ratio huge for every mover, so every
  dynamic body then scans every body and calls `get_aabb()` per pair —
  O(n²) per step, replacing the previous O(n) global-min/max-speed
  computation. The new test (`distant_tiny_collider_does_not_force_substeps`)
  uses two bodies and pins the step count, not the cost. Correctness
  is fine; large worlds with any fast mover pay quadratic setup per
  frame on top of the substeps themselves.
- Fix: run the swept scan over the existing spatial hash (query the
  mover's swept AABB) instead of all bodies, or cache per-body AABBs
  once per `step` and reuse them in the scan.

### F12 — Low — RPF slow-path trigger misses backslash edge cases (`8cfc977`)

- Where: `crates/asset/src/rpf.rs:262-270`
  (`needs_slow_normalization`); doc comment at `:258-261` claims empty
  segments trigger the slow path.
- Evidence: the code checks `starts_with('/')`, `ends_with('/')`, and
  `contains("//")`, but not the backslash equivalents. Queries such as
  `"textures\\diffuse.dds\\"` (trailing backslash),
  `"\\textures\\diffuse.dds"` (leading backslash), and
  `"textures\\/diffuse.dds"` (empty segment via mixed separators)
  miss the fast hash (backslashes fold to `/`, producing mismatched
  hashes), fail `needs_slow_normalization`, and return `None` — even
  though `normalize_path_full` would resolve all three. The new test
  covers only forward-slash variants.
- Fix: check both separators for leading/trailing and treat any empty
  split segment (the split already uses both separators) as slow-path.

### F13 — Low — blended rail stop requires continued `update_rail` calls (`d4b69e6`)

- Where: `prologue/src/camera.rs:624-632` (`stop_rail`),
  `:721-722` (fitted blend rate), `:1029-1044` (`view` blending).
- Evidence: after `stop_rail`, the rail stays `active` with frozen
  or slowly-fading weight and `view()` keeps blending it over the
  gameplay camera indefinitely. The fade only advances inside
  `update_rail`; a caller that stops driving the rail after calling
  `stop_rail` (the natural reading of "stop") strands the camera
  blended forever. The doc comment does say the fade happens "on
  subsequent `update_rail` calls", and the rail has no production
  caller yet (documented in the commit), hence Low. Relatedly, the
  fade rate uses the duration-fitted `blend_out` (`:701-707`), not
  `CameraRail::blend_out` as documented at `:387-389` — short rails
  fade out much faster than the stated window.
- Fix: advance the stopping fade in `view()` by a caller-supplied dt,
  or document/enforce that `stop_rail` requires continued
  `update_rail` calls until it returns false; use the unfitted
  `rail.blend_out` for the stop rate or correct the doc.

### F14 — Low — transport sequence latch fires with nothing to send (`b886f03`)

- Where: `crates/net/src/transport.rs:513-521` (sender latch),
  `:425-433` (failed-channel path).
- Evidence: the `next_sequence == u32::MAX` check is the first
  statement in the new-payload loop, *before* the queue-empty,
  congestion-window, and in-flight-cap checks below it. A channel
  whose last usable sequence (`MAX-1`) was sent on the previous poll
  therefore latches `failed` on the next poll even with an empty
  queue; the failed path then suppresses retransmission of the still
  unacked `MAX-1` packet, so a single lost datagram at the boundary
  is unrecoverable instead of merely ending new sends. Boundary-only
  (2^32 packets), hence Low.
- Fix: move the latch to after the pop/capacity checks, i.e. only
  when a new sequence is actually about to be allocated; let pending
  retransmits and ACK retirement continue until expiry.

## Commits reviewed with no finding

- `90bc65a` (navigation): generation-wrap handling in
  `NavScratch::begin` is sound (re-zero only on wrap to 0); closed-node
  reopening and epsilon removal in A*/cluster Dijkstra terminate
  (heap entries are re-checked against `g`); exact-endpoint insertion
  keeps the centre waypoint inside the same cell; portal-cost
  rejection for non-finite/non-positive costs is a documented,
  intentional semantics change with no in-tree callers passing such
  values. `NavGrid::new` still panics on overflow dimensions — now a
  deterministic checked-mul panic, covered by a test.
- `8d49bb7` (RAGE pointers/LOD): rejecting upper-32-bit pointers
  matches the recorded format evidence (`docs/RAGE_FORMAT_NOTES.md`:
  upper half zero on x64); LOD/geometry slot preservation is
  consistent (`geometry_index`/`lod_index` carried through);
  non-finite channel values are preserved by design and filtered by
  the GTA assembly layer.
- `cf07146` (audio): use-site sanitisation, partial-frame handling and
  overflow guards check out against the new tests; `sample_at` index
  arithmetic cannot overflow after the checked multiply.
- `ca0e581` (animation): duration-from-max-key and
  `refresh_duration` are sound; the sorted-keys `debug_assert` in
  `find_segment` is O(n) per sample in debug builds only (release
  unaffected; unsorted keys via public fields remain a documented
  misuse).
- `a344530`, `ca85487`, `300724c`: test-only commits; assertions are
  substantive (mutation sweep with `catch_unwind`, strict fade
  progress/direction, w==0 branch actually exercised). No production
  change to review.
- `b886f03` session/crypto paths other than F14: empty-ciphertext
  sentinel is safe for the in-tree AEAD (a seal always emits a tag);
  secret wiping on terminal paths and `Drop` is idempotent; the
  X25519 clone-without-secret matches the template-clone usage in
  `SessionTable`. One residual nit not counted above: a client whose
  `start()` failed on randomness keeps `failure() == Some(CryptoFailure)`
  even after a successful retry, because `start` never clears
  `failed` — stale diagnostic only, `receive` does not consult it.

## Verification runs (targeted, no workspace build)

Run against the working tree at review time (HEAD sources for the
reviewed files; several unrelated files were dirty with other agents'
work — see External below):

| Command | Result |
|---|---|
| `cargo test -p ow-asset --lib` | 321 passed |
| `cargo test -p ow-render --lib rasterizer` | 15 passed, 1 ignored |
| `cargo test -p ow-world --lib navigation` | 26 passed |
| `cargo test -p ow-physics --lib` | 68 passed |
| `cargo test -p ow-input --lib` | 83 passed |
| `cargo test -p ow-net --lib` | 142 passed |
| `cargo test -p ow-audio --lib` | 112 passed |
| `cargo test -p ow-animation --lib` | 93 passed |
| `cargo test -p ferge-prologue --lib mission` | did not compile — External |

All F1/F2/F5 inputs above were constructed from the commits' own test
helpers/logic and traced through the current code; no source, test, or
config files were modified for this review.

## External failures

- `ferge-prologue` does not compile in the reviewed tree:
  `crates/gameplay/src/script.rs:1936` references
  `expected_max_frame_locals`, which does not exist in that file. That
  file is modified-but-uncommitted in the working tree and untouched
  by every commit in `9702a27..6ab91df`; labelled external. Consequence:
  the prologue mission/HUD findings (F3, F7, F8) are based on HEAD
  code reading, not on executing the prologue test suite.
- The working tree also carried unrelated uncommitted modifications
  during the review (e.g. `crates/render/src/deferred.rs`,
  `crates/audio/*`, `prologue/src/app.rs`, `crates/gameplay/*`).
  Suites listed above were green at run time despite that; findings
  cite HEAD line numbers verified with `git show`.
