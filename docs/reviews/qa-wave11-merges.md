# QA review — wave-11 merges (`f18934d..dd03c84`)

Scope: source commits in `git log --oneline f18934d..HEAD` at HEAD `dd03c84`,
reviewed with `git show <hash>` and full-file context at HEAD:

- `a25cffd` feat(prologue): carry detail and wrinkle maps through the forward PBR path
  (`crates/render/src/shader.rs`, `prologue/src/render.rs`)
- `bf89fea` feat(prologue): wire the inventory into the mission with a versioned save payload
  (`prologue/src/app.rs`, `prologue/src/mission.rs`, `prologue/tests/mission_tests.rs`)

Skipped as docs-only (verified by `--stat`): `dd03c84` (wave-10 QA archive).
Line numbers are at HEAD `dd03c84`. No source, test or config files were
modified; the only file written is this report.

## Counts

| Severity | Count |
|---|---|
| High | 0 |
| Medium | 3 |
| Low | 5 |
| Info | 2 |

Findings: M1 (shotgun pickup respawns after quick-load → reserve farm),
M2 (ammo-only pickup auto-equips and cancels the current reload),
M3 (shot statistics captured from the equipped weapon only),
L1 (Q-cycle does not cancel reload, unlike 1/2/3; results discarded),
L2 (forward/GPU wrinkle diverges from the software deferred path),
L3 (raw `normalize` retained around the new `safe_normalize` wrinkle block),
L4 (explicit-state draw blocks omit the new `u_has_*` flags),
L5 (string/flip-only pin tests do not verify the claimed parity or behaviours),
I1 (modern PBR pipeline still drops detail/wrinkle; unused by the prologue),
I2 (payload hardening residuals that `restore()` already neutralises).

Headline verdicts on the commissioned deep-dives:

- **Versioned save payload — no deterministic wrong-weapon path found.**
  Legacy saves are rejected by construction (version bits are always 0 in
  the legacy encoder, and legacy `drift_score` is always 0, so the payload
  tag also fails). A *realistic* drift score can never collide: the 2-bit
  tag `0b10 << 62` requires `drift_score ∈ [2^63, 3·2^62)`. Random/corrupt
  in-memory words are accepted only with probability ≈ 8e-6 (measured
  2/200000 in a replication of the exact algorithm). File corruption is
  already rejected earlier by the save format's CRC32. The 10-bit checksum
  *does* validate the payload against `flags`, but it covers only the
  payload, is unauthenticated, and adds no tamper protection beyond CRC32
  (both are forgeable with the public algorithm — save-editing trust level).
  Detail in Deep-dive A.
- **Forward detail/wrinkle parity — exact vs the GPU G-buffer path,
  divergent vs the software deferred path.** The new forward GLSL copies
  the GPU geometry shader's detail multiplier, wrinkle decode/clamp/blend
  line-for-line, and the host binds units 7/8 exactly like the deferred
  host. Against the *software* deferred renderer it differs in wrinkle UV
  scaling, degenerate-frame fallback, and byte-texture wrinkle decode
  (all pre-existing GPU-vs-software divergences the commit inherits; the
  new comments claim software parity). Detail in Deep-dive B.

## Tests run (targeted only)

- `cargo test -p ferge-prologue --lib inventory` — 11 passed.
- `cargo test -p ferge-prologue --lib forward` — 4 passed (3 new forward
  detail/wrinkle tests + 1 unrelated minimap name match).
- `cargo test -p ferge-prologue --lib weapon_switch` — 1 passed.
- `cargo test -p ferge-prologue --lib pickup` — 5 passed.

All 21 targeted tests passed. **External/tooling failure (not a test
failure):** each PowerShell invocation returned exit code 1 with a
`NativeCommandError` caused by redirecting cargo's stderr (`2>&1` makes
PowerShell wrap stderr lines as errors); every run printed
`test result: ok`. The `ow-render` shader test
(`pbr_shader_matches_the_deferred_detail_and_wrinkle_math`) was **not run**
— only `ferge-prologue` targeted filters were in scope; the identical
string pins in `prologue/src/render.rs` tests did run and pass. No
workspace-wide suite was run, per instructions.

---

## Findings

### M1 — Medium — `bf89fea`: shotgun pickup respawns on StreetShootout quick-load even when the restored inventory already carries it (repeatable reserve farm)

- Where: pickup spawn `prologue/src/mission.rs:548-556` (in
  `enter_stage(Stage::StreetShootout)`), checkpoint clear/re-enter
  `mission.rs:704,741`, save capture `prologue/src/app.rs:1760-1763`,
  pickup grant `prologue/src/weapons.rs:1120-1129` (`DEFAULT_AMMO = 60`,
  `weapons.rs:1048`).
- Evidence: `save_from_mission` captures the *inventory* (including a
  picked-up shotgun) into the save payload, but no pickup/world-item state
  is saved. On quick-load, `restart_from_checkpoint` clears `pickups`
  (`mission.rs:704`) and re-enters the stage (`mission.rs:741`); the
  StreetShootout entry dedup only checks the (now empty) pickup list
  (`mission.rs:551`), so a fresh shotgun pickup spawns at the truck even
  though the restored inventory already has the shotgun. Walking over it
  then takes the `has_kind` branch and grants +60 reserve. Loop
  F5 (save) → F9 (load) → walk over pickup → repeat: deterministic,
  unbounded (until the 12-bit payload saturates at 4095) shotgun reserve.
  Death-restart does not farm (the stage-entry checkpoint predates the
  pickup, so the gained ammo is correctly lost); only the save/load path
  farms, because it captures post-pickup inventory with pre-pickup world
  state.
- Minimal fix: in `enter_stage(Stage::StreetShootout)` also require
  `!self.inventory.has_kind(WeaponKind::Shotgun)` before pushing the
  pickup (checkpoint restores the inventory before `enter_stage` runs, so
  this is exact for both death-restart and quick-load). Add a regression
  test: pick up shotgun → `save_from_mission`/`checkpoint_from_save` →
  `restart_from_checkpoint` → assert no shotgun pickup respawned.

### M2 — Medium — `bf89fea`: ammo-only pickups auto-equip the weapon and cancel the current reload

- Where: `prologue/src/mission.rs:1752-1766` (`update_pickups` equips the
  slot of *every* granted `WeaponEvent::Pickup`), grant sites
  `prologue/src/weapons.rs:1120-1129` (already-carried → ammo) vs
  `:1130-1139` (new weapon).
- Evidence: the doc comment at `mission.rs:1733-1736` says "A newly
  granted weapon is equipped immediately", but the loop does not check
  whether the grant was new. The feedback layer *does* distinguish the
  cases — `WeaponEvent::Pickup { ammo }` with `ammo == 0` means new
  (`mission.rs:1613-1620`) — the equip layer ignores it. So walking over a
  respawned shotgun pickup while already carrying the shotgun (e.g.
  reloading the rifle) forcibly switches to the shotgun via
  `switch_to_cancelling_reload`, cancelling the rifle reload and rebasing
  recoil, every 20 s respawn. The CoolingDown workaround
  (`mission.rs:1757-1762`) additionally ticks every weapon by
  `SWITCH_COOLDOWN` (0.3 s of reload/bloom/recoil progress) as a side
  effect.
- Minimal fix: capture `was_carried = inventory.has_kind(kind)` before
  `try_collect` (robust vs the saturated-ammo `ammo == 0` edge) and only
  auto-equip when the weapon was newly granted. Add a regression test:
  carrying shotgun + rifle equipped/reloading → collect shotgun ammo →
  assert rifle still equipped and still reloading.

### M3 — Medium — `bf89fea`: shot statistics are captured from the equipped weapon only; shots from holstered weapons are lost at checkpoints

- Where: `prologue/src/mission.rs:617-622` (`save_checkpoint` reads
  `self.weapon()` stats/reload), `:677-691` (restart applies them to the
  equipped weapon), `:480-482` (`accuracy()` = equipped weapon only);
  per-weapon stats are independent fields (`prologue/src/weapons.rs:410-411`,
  accuracy at `:703`).
- Evidence: pre-inventory there was one weapon, so stage-entry
  checkpoints preserved cumulative accuracy. Now: fire the pistol during
  the shootout, switch to the rifle, and the Getaway stage-entry
  checkpoint captures the rifle's (0,0); the pistol's shots are discarded
  from `checkpoint_shots`, and death-restart rebuilds fresh weapons from
  the snapshot (which carries no stats) and applies the rifle's counters.
  `accuracy()` (pass screen `prologue/src/app.rs:819`, smoke report
  `prologue/src/smoke.rs:593`) likewise reports only the currently
  equipped weapon. The paired tests only exercise the single-weapon path
  (`mission.rs` checkpoint-restart statistics tests).
- Minimal fix: aggregate across slots — sum `shots_fired`/`shots_hit`
  over `Inventory` slots (via `slot(WeaponSlot::ALL)`) in
  `save_checkpoint` and in `Mission::accuracy()`; keep applying the total
  to the equipped weapon on restart so existing tests keep their meaning.
  Add a regression test: fire pistol, switch to rifle, save checkpoint,
  wreck inventory, restart, assert total accuracy preserved.

### L1 — Low — `bf89fea`: Q-cycle uses the non-cancelling switch while 1/2/3 cancel reload; both hotkey results are discarded

- Where: `prologue/src/mission.rs:1695-1714` (`switch_weapon` →
  `switch_to_cancelling_reload`; `cycle_weapon` → `next_weapon`/
  `previous_weapon`), `prologue/src/weapons.rs:862-872,909-932` (cycle
  routes to plain `switch_to`), `prologue/src/app.rs:1067-1075` (results
  ignored), `prologue/src/app.rs:174-182` (`weapon_switch_edges` can
  return a slot *and* cycle together).
- Evidence: pressing Q during a reload silently does nothing
  (`SwitchResult::Reloading` from `switch_to_inner`,
  `weapons.rs:882-884`), while pressing 1/2/3 in the same state cancels
  the reload and switches. Pressing Q during the 0.3 s switch cooldown,
  or a slot key and Q in the same frame (slot switch sets the cooldown,
  `:903`, so the cycle immediately returns `CoolingDown`), is likewise
  dropped with no feedback — the edge is consumed because
  `prev_weapon_keys` updates unconditionally (`app.rs:1081`).
- Minimal fix: give `Inventory` cancelling cycle variants (or a
  `cycle(cancel_reload)` parameter) and use them from
  `Mission::cycle_weapon`; have `handle_hotkeys` flash the weapon name on
  success (and optionally the reason on failure), matching the F3/F4
  pattern directly above (`app.rs:1053-1066`).

### L2 — Low — `a25cffd`: forward wrinkle math matches the GPU G-buffer but not the software deferred path the comments claim to mirror

- Where: forward `crates/render/src/shader.rs:399-416` (comment "Mirrors
  the deferred software and G-buffer paths"); GPU G-buffer
  `crates/render/src/gpu_deferred.rs:237-256`; software
  `crates/render/src/deferred.rs:2110-2125` (single `sample()` scales the
  UV once and samples *both* detail and wrinkle at the scaled UV),
  `:2183-2222` (`perturb_normal`).
- Evidence (three divergences, all pre-existing GPU-vs-software, now
  inherited by the forward path):
  1. **Wrinkle UV scale:** software samples the wrinkle texel at
     `uv * detail_scale` (`deferred.rs:2111-2125`); both GPU shaders
     sample at unscaled `v_uv` (`gpu_deferred.rs:242`,
     `shader.rs:403`). With `detail_scale != 1` the wrinkle pattern
     differs between software and GPU/forward rendering.
  2. **Degenerate tangent frame:** software synthesizes an orthonormal
     basis around the normal (`deferred.rs:2200-2214`); GPU/forward zero
     the tangent/bitangent via `safe_normalize`, collapsing the
     perturbation to ±N (`gpu_deferred.rs:243-246`, `shader.rs:404-406`).
  3. **Byte-texture decode:** GPU decodes `tex * 2.0 - 1.0`
     (`gpu_deferred.rs:242`, `shader.rs:403`); software `perturb_normal`
     only clamps the sampled texel to −1..1 (`deferred.rs:2191-2195`),
     so a byte-backed wrinkle texture (texels in 0..1) yields x/y/z ≥ 0
     in software but −1..1 on GPU.
  Latent in production: `detail_scale` is only ever `Vec2::ONE` outside
  tests (`prologue/src/assets.rs:101`; the single non-default assignment
  is a test at `assets.rs:1682`).
- Minimal fix: pick one semantics — recommend sampling the software
  wrinkle at the unscaled UV and decoding texture-sourced texels
  `*2−1` in `DetailBinding::sample` (matching both GPU shaders and the
  normal-map convention) — and correct the `shader.rs:384-385,399-401`
  comments to name the GPU G-buffer path specifically until parity holds.

### L3 — Low — `a25cffd`: the new wrinkle block uses `safe_normalize` but the surrounding base-normal paths still use raw `normalize`

- Where: `crates/render/src/shader.rs:392` (`N = normalize(v_world_normal)`),
  `:395-397` (normal-map `normalize` of T/B/result), `:413` (cancelling
  fallback `N = normalize(v_world_normal)` — added by this commit);
  contrast GPU G-buffer `crates/render/src/gpu_deferred.rs:231-235,253`
  (safe everywhere) and the new block itself `shader.rs:404-406,410`.
- Evidence: a degenerate (zero/non-finite) vertex normal or tangent makes
  GLSL `normalize` undefined (typically NaN propagation into all lighting
  for the fragment), exactly what the commit's `safe_normalize`
  (`shader.rs:264-269`, comment "would make GLSL normalize undefined;
  keep the wrinkle frame finite") was added to prevent — but only inside
  the wrinkle block. The cancelling-blend fallback at `:412-414` also
  discards the normal-mapped `N` and re-derives from the vertex normal
  (the GPU path does the same at `gpu_deferred.rs:252-254`; the software
  path keeps its base normal, `deferred.rs:2217-2218`).
- Minimal fix: use `safe_normalize` for `N`, T, B and the normal-map
  result (mirroring `gpu_deferred.rs:231-235`), and in the cancelling
  fallback restore the pre-wrinkle `N` saved before the wrinkle block
  instead of re-normalizing `v_world_normal`.

### L4 — Low — `a25cffd`: explicit-state draw blocks omit the new `u_has_detail`/`u_has_wrinkle` flags, relying on the previous tail reset

- Where: `prologue/src/render.rs:1228-1233` (static groups; comment
  "state is set explicitly instead of relying on the previous frame's
  tail reset"), `:1268-1271` (actors), `:1345-1347` (particles),
  `:1372-1374` (emissive), `:1420-1439` (water) — all set
  `u_has_texture`/`u_has_normal_map`/`u_has_specular_map` but neither new
  flag. Safety currently depends on `draw_textured`'s tail reset
  (`render.rs:1833` → `reset_program_material`, `:787-788,797-798`).
- Evidence: the commit added two sampler flags to the shared PBR program
  and updated the reset helper and `draw_textured`, but not the five
  blocks that (per the `:1228` comment) exist precisely to not depend on
  the tail reset. Today every path that sets `has_detail=1`
  (`draw_textured`) ends with the reset, so no leak is reachable; but the
  next early-return/panic-path/passthrough that skips a reset silently
  leaks detail/wrinkle sampling (on units 7/8) into static geometry,
  particles, water, etc.
- Minimal fix: add `u_has_detail=0`/`u_has_wrinkle=0` to those five
  blocks (4 lines each block, matching the existing explicit-flag
  pattern), or route them through `reset_program_material` first.

### L5 — Low — `a25cffd` + `bf89fea`: pin tests assert substrings/single-bit flips, not the claimed semantics

- Where: `crates/render/src/shader.rs:1694-1733` and
  `prologue/src/render.rs:2610-2669` (forward tests assert declaration
  strings and five math substrings; neither asserts the wrinkle sampling
  UV expression `texture(u_wrinkle_map, v_uv)` — the exact line where L2
  lives); `prologue/src/app.rs:2144-2171` (corruption test flips only
  payload bit 0 and *recomputes* the checksum for the bad-kind case).
- Evidence: the shader pins pass under any semantics-preserving or
  semantics-breaking edit that keeps the substrings (e.g. scaling the
  wrinkle UV, changing the blend fallback, dropping the clamp on the
  sampled-but-untested terms). The save test never exercises: foreign
  `drift_score`+`flags` pairs, current-slot-empty payloads, duplicate
  kinds, saturation interacting with the legacy pair, or any of the
  M1–M3 behaviours (no test combines pickups with save/load, ammo grants
  with equip state, or stats with weapon switches).
- Minimal fix: add a numeric CPU reference for `perturb_normal`-equivalent
  GLSL math (or extend the existing GPU/software parity harness with a
  `detail_scale≠1` + degenerate-frame case), assert the wrinkle UV line
  in the string pins, and add the three behavioural regressions from
  M1–M3 plus a foreign-drift rejection test.

### I1 — Info — `a25cffd`: the modern forward pipeline still drops detail/wrinkle (unused by the prologue)

- Where: `crates/render/src/pbr_pipeline.rs:105`
  (`MODERN_PBR_FRAGMENT_SHADER` declares no `u_detail_map`/`u_wrinkle_map`;
  verified by search: no matches in the file).
- Evidence: the commit's "forward PBR path" is the legacy
  `PBR_FRAGMENT_SHADER` the prologue actually binds
  (`prologue/src/render.rs:806-818`). The modern pipeline is referenced
  only by its own tests, so there is no shipped impact today; but a
  future forward-path migration to `pbr_pipeline` would silently re-drop
  both maps. Fix when/if that pipeline gains a host: mirror the six
  uniforms there. No action required for this wave.

### I2 — Info — `bf89fea`: payload accepts structurally odd snapshots, but `restore()` neutralises them (no panic, no kind substitution beyond the payload's own)

- Where: `prologue/src/app.rs:1675-1700` (`unpack_inventory` does not
  require the current slot to be present, kinds to match their home
  slots, or kinds to be unique); `prologue/src/mission.rs:179-226`
  (`InventorySnapshot::restore`); saturation `app.rs:1664-1667`
  (magazine ≤31, reserve ≤4095) with test `app.rs:2119-2141`.
- Evidence: duplicate kinds collapse by-kind with the later slot's ammo
  winning (`mission.rs:198-210`); wrong-home kinds are re-homed by
  `give_weapon` while ammo follows the kind; an empty current slot falls
  back to the first carried kind (`mission.rs:212-218`); the equipped
  *kind* always follows the kind stored at the saved current slot, so a
  colliding/forged payload equips a wrong weapon only in the sense that
  anyone who can forge the 10-bit checksum (public algorithm) or the
  file CRC32 could write any inventory — the same trust level as editing
  cash/health in the save. Saturation loss above 4095 reserve is
  unreachable in the mission flow (fixed starting reserves ≤240; the only
  ammo source is the shotgun pickup at +60). No change required beyond
  documenting that the checksum is corruption detection, not integrity.

---

## Deep-dive A — versioned inventory save payload

Layout (HEAD): payload in `drift_score` (`prologue/src/app.rs:1763`):
tag `0b10` at bits 62–63, per-slot 19-bit records starting at bit 5
(kind 2 bits, magazine 5, reserve 12; `:1653-1671`), present mask bits
2–4, current index bits 0–1. `flags` carries the legacy `SaveProgress`
fields (bits 0–53, `:1550-1556`), the inventory version `1` at bits
35–37 (`:1565-1567` — inside the unused gap between `collected` 32–34
and `cops_killed` 40–47) and the 10-bit checksum at bits 54–63
(`:1568-1569`). No bit overlaps with the legacy layout — verified
field-by-field against `SaveProgress::encode` (`:1593-1611`).

**Can a legacy save map to a wrong weapon? No (deterministic).** The
legacy encoder zeroes all unassigned flag bits, so bits 35–37 are 0 and
`decode_inventory` returns `None` at the version check
(`app.rs:1727`) before the checksum is consulted; restore then uses the
legacy Rifle + magazine/reserve pair (`mission.rs:658-667`), exactly the
pre-inventory behaviour (pinned by
`a_legacy_save_without_inventory_restores_the_rifle`, passing). Legacy
`drift_score` was always written as 0, so the tag check (`:1676`) would
also reject it independently.

**Can a corrupt save map to a wrong weapon? Only via checksum collision,
and file corruption never reaches the decoder.** `SaveGame::decode`
verifies the payload CRC32 before parsing (`crates/gameplay/src/save.rs:223-225`),
so a bit-flipped save *file* is rejected wholesale. For in-memory/foreign
words, `inventory_checksum` (`app.rs:1704-1710`: xor-shift/multiply
finalizer, top 10 bits) is compared at `:1730-1733`. Empirical replication
of the exact algorithm (fixed-seed Python): **0 of 128,000 single-bit
payload flips preserved the checksum** (the multiply/xor-shift structure
avalanches single-bit changes out of the top 10 bits), and **2 of 200,000
fully random (`drift_score`, `flags`) pairs decoded successfully** —
consistent with the theoretical (1/8 version) × (1/1024 checksum) ×
(1/4 tag) × (3/4 valid current) × (7/8 non-empty mask) × (kind-valid
factor) ≈ 8e-6. So the checksum *is* validating, at exactly its 10-bit
width: strong against accidental corruption, worthless against forgery
(public algorithm, no key — same as the file CRC32). Kind code 3,
current index 3, and empty mask are hard-rejected (`app.rs:1679-1690`),
so a colliding payload still cannot produce an out-of-range slot or a
nonexistent weapon enum; whatever it does equip is its own carried kind
(see I2).

**Can the payload collide with a real drift value? No for any realistic
score.** Acceptance requires bits 63–62 `== 0b10`, i.e.
`drift_score ∈ [2^63, 3·2^62) ≈ [9.22e18, 1.38e19)` — a drift score that
large cannot occur in play, and no other workspace code reads
`drift_score` as a score (search: only `save.rs` default/encode/decode).
The residual risk is the reverse direction: `drift_score` is now silently
repurposed — if a future gameplay feature uses the field for a real
score in the same save slots, prologue saves would present a ~1e19
"score" and foreign saves would need the version+checksum+tag alignment
above (≈1/100k for random u64s) to be misread as inventories. Acceptable
for this wave; worth a comment at the repurposing site (one exists at
`app.rs:1558-1564`).

## Deep-dive B — forward detail/wrinkle parity with the deferred path

Line-by-line (forward vs GPU G-buffer — the prologue's deferred path):

| Aspect | Forward (`shader.rs`) | GPU G-buffer (`gpu_deferred.rs`) | Match? |
|---|---|---|---|
| Detail UV + clamp | `texture(u_detail_map, v_uv * u_detail_scale)`, `clamp(rgb,0,1)` (`:387-388`) | identical (`:228-229`) | yes |
| Wrinkle decode | `clamp(tex*2−1, −1, 1)` (`:403`) | identical (`:242`) | yes |
| Raw TBN (no orthogonalization) | `T*x + B*y + N*z`, safe-normalized (`:404-406`) | identical (`:243-246`) | yes |
| Strength clamp + blend | `clamp(strength,0,1)`, `N*(1−s) + perturbed*s` (`:407-410`) | identical (`:247-250`) | yes |
| Base normal / normal-map path | raw `normalize` (`:392,395-397`) | `safe_normalize` (`:231-235`) | **no (L3)** |
| Cancelling-blend fallback | `normalize(v_world_normal)` (`:413`) | `safe_normalize(v_normal)` (`:253`) | **no (L3)** |
| Host units/scalars | 7/8, per-range flags (`render.rs:1802-1822`) | 7/8 (`gpu_deferred.rs:56-59,2215-16,2284-85`) | yes |
| Tail state | reset incl. unbind 7/8 (`render.rs:787-798,1833`) | n/a (own program) | yes |

Against the *software* deferred path the forward (and GPU) shaders
diverge as detailed in L2 (wrinkle UV scaling, degenerate-frame basis,
byte decode). One further pre-existing difference is out of this commit's
scope but worth recording: the forward path samples the albedo texture
raw (`shader.rs:375-377`) while the GPU G-buffer pow-decodes sRGB
(`gpu_deferred.rs:222`) — detail multiplication itself is identical on
both paths, so this does not affect the new feature's parity.

Verified OK in `a25cffd`: sampler units 7/8 clear of 0/1/2 and the bone
texture (6); `NEUTRAL_MATERIAL`/reset updated (`render.rs:749-802`);
`PBR_SET_UNIFORMS` extended (`shader.rs:1528-1533`); the sole
`draw_textured` caller passes the PBR program (`render.rs:1283`).

## Verified OK (bf89fea, beyond the deep-dives)

- Trigger state never crosses a switch: `switch_to_inner` resets both
  weapons (`weapons.rs:893-901`) and `Mission::switch_weapon` rebases
  recoil tracking (`mission.rs:1722-1729`, test
  `switching_weapons_gives_back_the_outgoing_recoil`).
- Holstered weapons keep ticking (reloads finish) via
  `Inventory::tick` on all slots (`weapons.rs:942-955`, called at
  `mission.rs:803`; test `the_mission_ticks_every_inventory_weapon`).
- Pickup events are drained with feedback the same frame
  (`mission.rs:829-839,1611-1621`) and collection is gated to alive
  on-foot players (`mission.rs:1741-1742`).
- Save writes the equipped weapon's ammo in the legacy pair *and* the
  full payload (`app.rs:1749-1763`), so an older build's reader still
  recovers the equipped weapon; payload round-trip, saturation, legacy,
  and switched-inventory tests pass (see Tests run).
- `Checkpoint`'s new field is additive within the workspace: all
  in-repo literals were updated (mission/app/tests) and the
  `inventory: None` fallback reproduces pre-inventory restores exactly.
