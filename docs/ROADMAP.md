# Ferge Roadmap

Living backlog for the engine, kept in sync with merged commits. "Done" means
implemented, tested and merged.

## Done (highlights)

- Deferred renderer: software reference + OpenGL GPU path (Prologue default),
  shadow maps (directional/spot/point), SSAO, bloom, tone mapping, FXAA, GGX
  metallic/roughness, per-material albedo/normal/surface textures, and an
  asserted GPU/software lighting parity (MAE < 0.02).
- Render TAA/point shadows: TAA jitter/history resolve, per-light point cube
  shadows with owner-indexed spot shadows and cube binding, cached uniform
  locations (`7716d20`).
- Software wrinkle/particle instancing: software wrinkle/detail maps, particle
  instancing, GPU-aligned SSAO, shadow ownership (`0c29a45`).
- Rasterizer/renderer perf: scratch reuse, fused depth test, specialized
  texturing, incremental edges (`660616e`); borrowed renderer accessors, short
  stats lock, streamer focus skip, cached VRAM accounting (`bb7cd78`,
  `1b0b1df`); pinned vertex ABI and specialized bilinear sampling (`03ff132`).
- Cascaded shadow maps: split/fitting math + `ShadowPass` cascade API
  (`7fd052a`), per-cascade software deferred maps and cascade selection
  (`585eaae`), GPU cascade texture array with per-layer FBOs and
  transactional resize (`a386bf4`).
- Render QA wave: edge-aware CPU SSAO, texture-backed detail/surface maps,
  GPU TBN parity, exact cube PCF, light caps (`9213033`); edge-aware GPU SSAO
  taps (`a400618`); GL-conformant point-cube faces + asserted cube orientation
  and fog parity scene (`9d481b4`); GLSL interface validator/uniform audit
  (`a0b501b`); focused parity scenes (`508cd69`); parity coverage/p95/edge-MAE/
  cube-depth asserts with loud no-GL-context failure (`8484f04`).
- TAA hardening: history sanitization, depth rejection, camera-cut reset,
  FXAA skip, lazy history allocation, real resolved readback (`488be06`);
  TAA-enabled parity variant with convergence/first-frame/reset/non-finite
  asserts (`af2049b`).
- Particles: camera-facing billboards, live-only vertices, reusable buffers
  (`e061616`); stable back-to-front prologue quad ordering (`19b7b61`).
- GTA asset pipeline: RPF7 reader, RSC7 drawables/fragments/skeletons, `.ydd`
  dictionaries, `.ytd` textures (BC1/BC2/BC3/BC7), embedded material maps, and
  the GTA ped mesh bound to the recovered skeleton with retargeted Mixamo clips.
- Asset RAGE reader: vertex declarations from the vertex buffer, semantic-bit
  channels, single shader entry per LOD, bone scale, decompression cap
  (`4776588`); spec-correct 565 expansion, bounded texture allocation,
  truncated-mip handling, overflow-safe reads, BC7 validated against an
  independent decoder (`ab51560`); BC4/BC5/A1R5G5B5 decoding with real ATI2
  evidence (`3de545b`); legacy RSC7 reader quarantined (`91f2e1f`).
- RPF resources + buffered I/O: decode resource entries via TOC sys/gfx flags
  with bounded inflate, OPEN archives only (`ddcf60b`); buffered RPF I/O,
  allocation-free hashed path lookup, decompressor sniffing (`90fcf58`);
  Condvar-based async streamer with completion channel (`a8668f7`).
- `.ycd` parser: clip-dictionary header parser validated on the vehicle clip
  population (`69cdfa0`); hash verification, phantom tolerance, root-tag gate,
  bounded scans/chunks, RPF TOC validation (`2f924d1`).
- Vehicle assembly: full assembly from fragments — bone-space parts,
  materials, LOD policy, GLB export (`e19e6c3`); binary header/count
  validation, true matrix-inverse part transforms, LOD slot merge, shader
  bounds, GLB padding (`cef8ab0`).
- Asset PTFX/ped assembly: structured PTFX rule decoding and complete ped
  assembly with material bindings (`419974e`), PTFX window bounding/curve
  dedup and ped atlas/part fixes (`73cec61`).
- Animation: skeletons, clips, blend trees, layered masks, additive overlays,
  two-bone IK, morph targets and visemes; facial morph/viseme tracks with
  allocation-free sampling (`ffc87cd`), mask/NaN/duplicate-key/factor-clamp
  fixes (`5873037`); layered state machine with transitions, parameters and
  tagged events (`9fb6dfe`); ped pose driven by the layered machine
  (`c16e8c4`).
- Audio: software 3D mixer, buses, Doppler, LPF, WAV decoding, Schroeder
  reverb; occlusion, reverb zones and audibility voice stealing (`9bb46f7`),
  non-finite/filter/stealing/doppler/zone hardening (`8729e40`, `d74fe2d`);
  master bus with 3-band biquad EQ, compressor and soft limiter (`6948a46`);
  prologue master profile with reverb-zone interior crossfade (`7f9b4f5`).
- Networking: snapshot/delta replication, reliable sequenced transport over
  UDP, sessions with handshake/heartbeat/replay window/key rotation, production
  AEAD (ChaCha20-Poly1305) + X25519 behind the seam; AIMD congestion control
  with SACK fast retransmit and pacing, incl. the empty-shared-secret
  handshake fail-open fix (`d459d81`); protocol hardening — state gating,
  bounded queues, exact parsing, atomic deltas, proactive rekey (`c9c5426`);
  pending-expiry latch, seal-time rekey reservation, exact queue bounds and
  fallible encoders (`2361dc1`).
- Input: edge detection, accumulated mouse delta, cross-device bindings,
  radial dead zone, focus loss, axis cancellation (`57828b0`); post-update
  edges/wheel, analog bindings, modifiers, full focus loss, device scoping
  and the public feed API (`5688c3a`); key rebinding with conflict handling,
  INI persistence and menu capture (`c8ceefa`); native XInput polling merged
  into `PlayerInput` (`e715d23`).
- World terrain/water/heightfield: terrain streaming, water bodies and
  heightfield collision, with the spatial-hash broadphase wired into
  `PhysicsWorld` (`673b29c`); hierarchical navigation — bounded path
  smoothing, off-mesh portals, optimal hierarchical A*, scratch reuse
  (`37fd6fc`); population traffic — lane/car-following, ped avoidance,
  intersection reservations (`4931779`).
- Script VM: YSC-like bytecode VM with native dispatch and fiber integration
  (`ca5e0b7`); v2 call frames, wait opcodes, budget rollback/resume and
  snapshots (`6adc09d`).
- Simulation: 4-wheel raycast vehicles, `handling.dat` parser, anti-roll bars,
  ABS, traction control, weight transfer and tire slip curve (`2027c33`);
  wheel-slip state, bounded top speed, ABS/TC hysteresis, load-transfer
  physics and dt substepping (`b681aec`); grid A*, Verlet cloth/rope,
  behavior trees, script fibers.
- Memory/core/ECS/world/physics fixes: pool ABA, allocator UB, event/scene
  deadlocks, entity generation reuse, health bounds (`2ed9523`); plane
  broadphase, heightfield boundaries, deterministic streaming/solver, water
  sanitization (`59897c5`); atomic scene graph, validated free list,
  panicked-listener/job isolation, live node guards, linear subtree destroy
  (`4f76008`).
- Math/platform additions/fixes: matrix inverse, euler conversion, vector ops;
  atomic writes, stopwatch, `parallel_for` deadlock fix (`ee7b138`);
  scale-safe inverse/vector ops, robust euler, panic-safe thread pool,
  hardened atomic writes (`88a10d6`).
- Prologue integration: water surface pass, vehicle light/wheel visuals and
  deferred material parity (`fcbbba9`); audio occlusion, bank reverb zone and
  radio wiring (`f0f3be8`); retained-UI widgets (tweens, scroll lists,
  tooltips, data binding, focus trees, cached HUD layout) (`8dbbe24`);
  spatial collider index, LOS memoisation, single-pass capsule resolution
  (`71ab6ee`); terrain/water/heightfield/script-VM/audio integration asserted
  in the engine binary showcase (`01f586a`); TAA `video.taa` setting, video
  settings page and cached pause screen (`3068e96`); script-VM-driven police
  arrival beat with a native bridge into Mission state (`f3247b2`); mission
  script beat ticked from the app loop (`641820b`).
- Prologue gameplay wave: weapon recoil/bloom/hitscan/fire modes (`fbfedb9`),
  mission shooting through the weapon VM (`ad95c09`), recoil/fire-debt fixes
  (`43179bc`); live wanted HUD, checkpoint capture/teardown, invert-Y,
  BOM-tolerant settings (`daca298`); typed FX events, decals, muzzle flashes,
  pooled bursts (`a79e7eb`); HUD damage vignette, hit markers, wanted fills,
  minimap projection, ammo gauge (`012dc89`); vehicle damage visuals,
  detached wheels, skid marks (`5927744`); cop cover/flanking/burst/
  suppression/retreat (`3a55902`) with lethality rebalance (`802bb7e`);
  camera trauma shake, cinematic rails, look-at blending, FOV kick
  (`813cad5`).
- Prologue world grounding: actors/collision on a level heightfield
  (`ce022aa`) with stacked-floor terrain, exact triangle raycast, coverage
  mask, slope sweep and bounded probes (`fd90c71`); WaterBody-driven water
  pass with terrain depth (`2fa496a`).
- Tests/docs: cross-subsystem pipeline tests (`f74809d`); facade doctests
  green (`36dee4b`); measured 1295-test suite recorded and QA rounds archived
  (`69ac385`); Grand-V gap analysis resynced (`69cfb9a`).
- Infrastructure: prioritized async asset reads, RAGE-style VFS, job system,
  settings/save/pacing/XInput, generational memory pool.
- Parallel rasterizer + Prologue app-loop wave (the two items listed as
  uncommitted at `90fcf58`): span rasterization with hoisted shading,
  specialized sampler and parallel row strips, 3x and bit-identical
  (`48ccce2`); real `ow-input` rebinding UI and settings merge with fixed-step
  pacing, quick save/load and XInput wiring in the app (`01d6d32`,
  `a33282f`); expanded terrain/spawn/water/camera-rail/save-checkpoint/
  scripted-beat integration coverage (`2e60246`).
- Post-`90fcf58` resync wave (`47a5dc5`..`556d0ed`): CSM fixes and GPU wiring
  — straddling-triangle clip, caster-inclusive fit, config forwarding and
  per-cascade bias (`4ae81cc`), per-cascade GPU bias/offset, lazy program and
  FBO delete order (`888aab1`), cascades wired into the GPU deferred path
  (`556d0ed`); authenticated handshake v2 — transcript binding, identity
  signatures, CONFIRM bodies, trust policy (`5aad55e`) and half-open zombie
  session rejection (`52873b8`); bounded RAGE inflate errors and per-format
  vertex channel reads (`c559880`); PTFX denormal-curve rejection and ped
  atlas/orphan sanitisation (`2177434`); Prologue water surface/foam/shore
  fixes (`0ddbd84`); state-machine and ped-animator fixes asserted in the
  showcase (`8381677`, `e61d360`, `dc1005c`); camera rail/look-at hardening
  (`c57e311`); master-bus f64 biquad/EQ/compressor fixes and settings page
  (`bbbe58e`, `a1ff76f`); math/platform pool self-join, panic-safe
  `parallel_for` and numeric INI parsing (`12e291d`, `e710259`); population
  lane/reservation/steering fixes (`61b265c`); HUD minimap convention fix
  (`76df370`); window resize wired to the renderer (`fd064f2`); GPU detail/
  wrinkle maps (`26d1d6d`, `ca9445e`); GPU-equivalent software post stack
  (`03aae71`); weapon inventory library — slots, switching, pickups and
  per-weapon state (`c52e163`); CCD IK clamp/sanitise (`601cb72`).
- Post-`556d0ed` wave to HEAD (`19d622c`..`8cfc977`): navigation scratch
  generation restore, NaN endpoint guards, checked grid sizing and exact
  endpoints — NAV-F1/F2/F4 (`90bc65a`); RPF binary inflate bounded by TOC
  size, encrypted binary entries rejected and TOC payload extents validated
  before allocation — RPF-IO-F1/F3/F8 (`8cfc977`); asset pointer/LOD and YCD
  clip-name fixes (`8d49bb7`, `daf1667`, `b87e440`); physics exact heightfield
  rays, converged solver and deterministic broadphase (`f3795cb`); input
  opt-in latching for sub-frame taps (`596775a`); net fail-closed sequence/
  crypto errors and session-secret wipe (`b886f03`); audio raw-field
  sanitisation and mixing overflow guards (`cf07146`); animation clip/morph
  edge fixes (`ca0e581`) and math contract tests (`300724c`, `a8baa9b`);
  render panic-safe draw-state restore and non-finite raster rejection
  (`a7109ce`), zero-size cube shadow tolerance (`7443854`); HUD extras wired
  into production — live ammo gauge, hit markers, wanted value and animation
  resets (`aee0af8`, partial: see Next); mission checkpoint weapon stats,
  trigger release/rebase (`sync_trigger`) and event drain (`f1f3552`,
  partial: see Next); camera library-only rails documented (`d4b69e6`); fade
  and layer-interruption tests (`9702a27`, `ca85487`); measured 1856-test
  baseline recorded at `556d0ed` (`19d622c`).

## In flight

Uncommitted work in the tree at this sync (verified with `git status --short`
and `git diff --stat` at HEAD `8cfc977`, 2026-12-10, before this docs sync):

- **Modified, not merged** — `crates/asset/src/gta.rs`,
  `crates/asset/src/ptfx.rs`, `crates/gameplay/src/handling.rs`,
  `crates/gameplay/src/script.rs`, `docs/agent-dispatch.md` and
  `prologue/src/render.rs`. Their diffs belong to their owners; nothing here
  is claimed as merged. (The parallel rasterizer and Prologue app-loop items
  previously listed here are merged — see Done, `48ccce2`, `01d6d32`.)
- **Untracked (reports and tooling only)** — `.opencode/`, `docs/design/`,
  `docs/reviews/backlog-consolidated.md`, `docs/reviews/doc-drift.md` and 27
  untracked `docs/reviews/qa-*.md` reports (asset-pipeline, async-streamer,
  camera, csm, gta-assembly, hud, inventory, master-bus, math-platform2,
  mission-weapons, navigation, net-auth, net3, ped-animator, population,
  post-parity, prologue-water, prologue-water2, rage-reader2, rebinding,
  rpf-io, soft-deferred, state-machine, taa, terrain-integration, thread-pool,
  wave1-merges). A clean clone therefore does not load the routing plugin or
  carry the design/QA files until they are committed by their owners.

## Session baseline (2026-12-10)

- HEAD `8cfc977` (`fix(asset): bound binary inflate, reject encrypted entries
  and validate TOC extents`); `git log --oneline 90fcf58..HEAD` is the
  52-commit range reconciled above. Previous roadmap sync `47a5dc5`; the
  1856-test baseline was recorded by `19d622c`. The tree can be dirty during
  the wave (see In flight above).
- Last measured full suite: **1856 passing, 0 failed, 8 ignored** at
  `556d0ed` (`cargo test --workspace --no-fail-fast`, 52 test binaries;
  includes the local gitignored `gta_extract` test). No newer passing count
  is claimed at `8cfc977` — this sync ran no full suite, and `#[test]`
  attribute counts are not passing counts. The 1295 count at `69ac385` is
  superseded.
- Model variants (2026-12-09 session note, environment state only): the
  session then used `opencode/muse-ember-1.1-free` /
  `opencode/subq-savant-1.4-free`. No tracked OpenCode config in this repo
  verifies current availability; do not treat this as a repo fact.

## Next (ranked)

Re-audited 2026-12-10 against HEAD `8cfc977`. Items marked RESYNCED/PARTLY
RESYNCED had their headline fixes merged after `90fcf58` (see Done); only the
named remainders are still queued — do not treat the original QA severities
below as untouched. Items 1–4 and 20 are the unmapped clusters from
`docs/reviews/backlog-consolidated.md` (snapshot at `556d0ed`), rechecked
against HEAD.

1. **Async streamer liveness (High, ASYNC-F1/F2)** (`qa-async-streamer.md`):
   `wait`/`wait_timeout` hold the completions mutex for the whole block so
   `poll`/timeouts behind a parked `wait` break their contracts —
   `crates/asset/src/async_streamer.rs:276-288`; `shutdown(&mut self)` can
   never run concurrently with a parked `wait(&self)` —
   `async_streamer.rs:304-313`. Plus F3 wakeup accounting, F4 in-flight
   accounting, F5 worker-panic loss, F6 unbounded buffers (same file).
2. **Software post-stack parity (High POST-PARITY-F1; Medium F2/F3/F6)**
   (`qa-post-parity.md`): bright pass samples the wrong texel at many even
   resolutions via float `nearest_texel` — `crates/render/src/deferred.rs:2489-2492`,
   used at `:2520-2524` and in the composite at `:1672-1678`; alpha destroyed
   at tone mapping (`deferred.rs:1728`); quarter-downsample divergence at odd
   sizes and a power-of-two-only parity oracle (`deferred.rs` post tests).
3. **Weapon inventory residual (High INVENTORY-F1 residual; Medium F2/F9)**
   (`qa-inventory.md`): partly mitigated by `f1f3552` (release clears a
   buffered press; `sync_trigger` added at `prologue/src/weapons.rs:602`), but
   `switch_to_inner` still does not resync outgoing/incoming trigger state —
   `weapons.rs:850-872` (cf. `cancel_reload` at `:476-482`); holstered fire
   debt (F2), zero-grant pickups (F3) remain; `Inventory` is still not wired
   into the mission — single `Weapon` at `prologue/src/mission.rs:157`, no
   `Inventory` reference in `mission.rs`/`app.rs` (INVENTORY-F9).
4. **HUD extras residual (High HUD-F01/F-06 residual)** (`qa-hud.md`): core
   wiring landed in `aee0af8` (ammo gauge, hit markers, wanted value via
   `feed_hud_extras` — `prologue/src/app.rs:1171-1175`, draw at `:771-774`),
   but minimap blips are still hard-wired empty — `app.rs:862` `blips: &[]`;
   `wanted_exact` is an integer cast (`app.rs:1174`) so fractional stars stay
   unreachable, and hit markers carry no headshot flag (`app.rs:1177-1184`).
   Re-audit `qa-hud.md` F-06/F-09–F-19 against `aee0af8`/`76df370`.
5. **CSM residuals — RESYNCED** (headline CSM-1–CSM-4 addressed by `4ae81cc`,
    `888aab1`, `556d0ed`; no CSM item remains in the `backlog-consolidated.md`
    Top 20 at `556d0ed` — re-audit `qa-csm.md` lows CSM-5–CSM-17 against those
    commits before treating any as still open) (`docs/reviews/qa-csm.md`, on
   `7fd052a`/`585eaae`/`a386bf4`; original CSM-1–CSM-4 now addressed above).
   Remaining: re-audit CSM-5 bias margin, CSM-6 uniform-audit gap, CSM-7
   uncapped cascade counts and lows CSM-8–17 against `4ae81cc`/`888aab1`/
   `556d0ed`; only items still reproduced in merged HEAD stay queued.
6. **Network authentication + net round-3 residuals — PARTLY RESYNCED**
    (zombie-session HELLO fix `52873b8`, authenticated handshake v2 `5aad55e`,
    fail-closed sequence/crypto hardening `b886f03`; still open per
    `backlog-consolidated.md` Top 20: NET-AUTH-F1 no production Ed25519
    identity — `crates/net/src/auth.rs:247,285`, `crates/net/src/crypto.rs:27-31`;
    NET-AUTH-F2 TOFU pins unpersistable/split-brain — `auth.rs:106-143`).
   Done above: transcript binding / identity signatures (auth v2) and the
   `qa-net3.md` F1 zombie HELLOs. Remaining: production Ed25519 identity and
   persisted TOFU (above), stateless HELLO cookie/rate-limit
   (`docs/reviews/security-net.md` #2–#5; the design note is untracked in
   `docs/design/` and superseded in part by `5aad55e`), `qa-net3.md` F2–F4
   mediums as rechecked against `52873b8`/`b886f03`, F5–F9 lows, and
   security-net lows #12 sequence wrap, #13 zeroization, #14 fallible crypto
   wrappers, fuzz targets.
7. **Script-VM v2 residuals — STILL OPEN at HEAD** (no merged VM fix since
    `90fcf58`; `script.rs` modified-uncommitted — evidence at HEAD:
    `crates/gameplay/src/script.rs:1381-1385,1744` VM2-01) (`docs/reviews/qa-vm-v2.md`): VM2-01 (High) —
   snapshot after a wait loses the pending wait; `restore_snapshot`
   boundary/frame/counter validation (VM2-02/07/08); exact int/float
   comparison beyond 2^53 (VM2-03); `run_with_budget(0)` wait destruction
   (VM2-04); `argc` frame expansion (VM2-05). Lows VM2-06/09–14 are
   explicit spec decisions.
8. **RAGE reader + GTA assembly residuals — RESYNCED** (F1–F3 addressed by
    `c559880`; re-audit `qa-rage-reader2.md` F4–F14 and `qa-gta-assembly.md`
    remainder against merged HEAD, incl. the modified-uncommitted `gta.rs`).
   Done above: `qa-rage-reader2.md` F1 bounded inflate, F2 per-format vertex
   channels, F3 capped reservations (`c559880`), and GTA QA-08 LOD slots kept
   on bad pointers (`8d49bb7`). Remaining: re-audit `qa-rage-reader2.md`
   F4–F14 and `qa-gta-assembly.md` QA-GTA-03/04/07/10/11/13 (01/05/06/09/12
   landed in `cef8ab0`) against merged HEAD.
9. **Asset pipeline QA remainder — PARTLY RESYNCED** (PTFX/ped fixes in
    `2177434`; `gta.rs`/`ptfx.rs` modified-uncommitted — re-audit the
    `qa-asset-pipeline.md` remainder against merged HEAD) (`docs/reviews/qa-asset-pipeline.md`,
   supersedes the qa-asset remainder): ptfx #1–2 mediums (misaligned-phase
   denormal curves beat the true curve; stale `pending` rule), #3–4 lows;
   ped #5–6, #8 mediums (index-only validity, orphan vertices, discarded
   material-only `decl` parts), #7, #9–10 lows.
10. **Prologue water/vehicle-visual residuals — PARTLY RESYNCED** (headline
    water fixes in `0ddbd84`; WATER2-R1/R2 still listed open in
    `backlog-consolidated.md` Top 20 at `556d0ed` —
    `prologue/src/render.rs:165-172,390-398` foam, `:665-690` resize
    transaction; `render.rs` is also modified-uncommitted, so re-audit
    against the merged tree before fixing) (`qa-prologue-water.md`, on
   `2fa496a`). Done above: `0ddbd84` surface-above-ground, distance foam with
   edge fade, continuous shore tint and full material-state restore (original
   `qa-prologue-water.md` F1/F2/F6 headlines). Remaining: WATER2-R1/R2 above
   plus re-audit of `qa-prologue-water.md` F3–F5, F7–F14 and
   `qa-prologue-water2.md` R3–R7 against `0ddbd84` and merged HEAD.
11. **Animation state machine + ped animator — RESYNCED** (headline fixes in
    `8381677`/`e61d360`, asserted in `dc1005c`, edge fixes in `ca0e581`;
    re-audit `qa-state-machine.md`/`qa-ped-animator.md`/`qa-animation.md` lows).
   Sources `qa-state-machine.md`/`qa-ped-animator.md` (on
   `9fb6dfe`/`c16e8c4`) and `qa-animation.md`. Done above: bone-count layer
   mismatch, aim-mask authorship and event semantics (`8381677`, `e61d360`).
   Remaining: re-audit the mediums/lows in those three reports (incl.
   ped-animator F14 production wiring) against merged HEAD; no headline
   High from those reports is carried as untouched here.
12. **Vehicle v2 residuals — STILL OPEN at HEAD** (`crates/gameplay/src/handling.rs`
    is modified-uncommitted in the tree; no merged fix since `b681aec`) (`qa-vehicle-v2.md`, on `b681aec`): QA2-V01/V02
   High — wheel Euler instability below `v_crit`, brake-to-stop creep limit
   cycle at ±0.35 m/s; V03–V06 mediums (static load on sanitiser-legal
   configs, no reverse drive, construction-only sanitisation, ABS
   modulating the handbrake); V07–V10 lows (zero-drag top speed, TC flag
   latch, cosmetic gear ratios, low-speed slip reporting).
13. **Prologue camera residuals — RESYNCED** (rail/NaN/look-at hardening landed
    in `c57e311`; library-only rails documented in `d4b69e6` — re-audit the
    remaining `qa-camera.md` lows, incl. C08 production callers). Source
   `qa-camera.md` (on `813cad5`). Done above: QA-C01/C03 rail termination and
   NaN boundary, C02/C04–C07 look-at/validation (`c57e311`), C08 documented
   library-only (`d4b69e6`). Remaining: C09–C18 lows rechecked against merged
   HEAD, plus any production rail callers if wanted.
14. **Master-bus + audio residuals — RESYNCED** (master-bus F1–F4 addressed by
    `bbbe58e`/`a1ff76f` and raw-field sanitisation by `cf07146`; re-audit
    `qa-master-bus.md`/`qa-audio-v2.md` lows against those). Done above:
   `qa-master-bus.md` F1–F4 (`bbbe58e`, `a1ff76f`). Remaining: re-audit
   `qa-master-bus.md` F5–F10 and `qa-audio-v2.md` lows AV2-1, AV2-3, AV2-8,
   AV2-10, AV2-11/13/14 against `bbbe58e`/`cf07146`; AV2-4/5 are documented
   intentional pitch/reference changes.
15. **Mission/weapons residuals — PARTLY RESYNCED** (checkpoint weapon stats,
    trigger rebase and event drain landed in `f1f3552`; re-audit the lows
    below against it). Remaining: re-audit `qa-mission-weapons.md` F1/F3–F13
   (checkpoint/recoil/trigger/event items as affected by `f1f3552`),
   `qa-weapons.md` lows W06–W11 beyond `43179bc`, and `qa-prologue-v2.md`
   lows F1–F6 against merged HEAD.
16. **Foundations/math-platform/world-physics residuals — PARTLY RESYNCED**
    (thread-pool/Mat4 F1 fixed by `12e291d`/`e710259`; far-edge heightfield
    V2-01 fixed by `f3795cb` — re-audit the V2-03+ remainder against it).
   Done above: `qa-math-platform2.md` F1 pool self-join (`12e291d`), F2
   panic-safe `parallel_for`, and world-physics V2-01 (`f3795cb`). Remaining:
   re-audit `qa-math-platform2.md` F3–F15, `qa-world-physics-v2.md`
   V2-03–V2-24 (incl. V2-08/V2-11 plane broadphase/substep events from the
   backlog Top 20), `qa-foundations.md` L1–L9, and the `performance.md`
   also-rans (streaming rebuild/sort, `*_into` sampling APIs, cloth
   collision, BMP flush) against merged HEAD.
17. **Render residuals beyond the CSM/TAA waves** (re-audit rasterizer items
    against `48ccce2` and panic-safe restore `a7109ce`): `qa-soft-deferred.md`
    beyond `9213033` — F2 per-fragment HashMap lookups, F7 per-vertex
    normalization drift, F8 non-finite pixels, F9 fog guard disagreement,
    F10 stale shadow maps, F11 deferred particle instancing unwired,
    F12 CPU skinned bind pose. `qa-taa.md` beyond `488be06`/`af2049b` —
    TAA-05 forward overlays bypass TAA/unjittered projection, TAA-07
    Halton/EMA bias, TAA-08 RGBA16F stall/ceiling, TAA-10 toggle dead on
    the forward path. `qa-render-final.md` leftovers F5 (fixed normal
    offset), F9/F10 (rasterizer equivalence claims), F11 (panic-safe
    restore), F12 (GL_CULL_FACE leak), F15 (dead API surface).
18. **Terrain-integration residuals** (`qa-terrain-integration.md` beyond
    `fd90c71`): F6 `raycast_level` distance units, F7 LOS fingerprint
    staleness (3-of-N heights), F8 half-cell marching misses thin features,
    F9–F14 lows (footprint clipping, spawn path, `GroundProbe` semantics,
    `rebuild_terrain` bounds/cost, NaN heights via pub fields).
19. **Input/rebinding residuals — RESYNCED** (sub-frame tap latching landed
    in `596775a`; verify the `qa-input.md` remainder against it). Done above:
   rebinding conflict/INI merge (`a33282f`, `01d6d32`) and sub-frame tap
   latching (`596775a`, `qa-input.md` F5). Remaining: re-audit
   `qa-rebinding.md` F-01–F-15 and `qa-input.md` F7–F9 against merged HEAD.
20. **World re-audit remainders (population / navigation / RPF IO)**: the
    headline unmapped items are DONE — NAV-F1 scratch generations, NaN
    endpoints and checked grid sizing (`90bc65a`, `crates/world/src/navigation.rs`)
    and RPF-IO-F1/F3/F8 bounded binary inflate, encrypted-entry rejection and
    TOC extent validation (`8cfc977`, `crates/asset/src/rpf.rs`). Still queued
    as re-audit items: population F11/F12/F16/F18 (`qa-population.md`, via
    `backlog-consolidated.md` unmapped clusters) and the navigation/RPF-IO
    lows in `qa-navigation.md`/`qa-rpf-io.md` (e.g. RPF-IO-F2 seek behaviour)
    checked against `90bc65a`/`8cfc977` before any are treated as open.
21. **Lower queue**: `.ycd` remainder `qa-ycd.md` YCD-8–13 beyond `2f924d1`,
    rechecked against `daf1667`/`b87e440` (RPF open allocation, pointer
    high-bits, public-API traps, name/duration edges); minimal 2-peer
    multiplayer in the Prologue (after net auth, item 6); docs residuals
    (`docs/render_frame.bmp` provenance, extraction-tool headers per
    `clean-room.md` RISK-3). Done since the old queue was written: GPU
    wrinkle/detail maps end-to-end (`26d1d6d`, `ca9445e`) — the former
    "only `u_surface_map`" claim is superseded.

## Blocked or out of scope

- Full `player_zero` component set and ped/multi-clip `.ycd` dictionaries: the
  remaining components sit in AES-encrypted (NG) RPFs; only pre-extracted loose
  files are readable. Evidence (`docs/re/format-gaps.md` §0.2): stock archives
  (`x64a.rpf`…`x64w.rpf`, `common.rpf`, `update.rpf`, most DLC packs) carry the
  NG encryption word `0x0FEFFFFF` — 16-byte RPF7 headers are plaintext but TOC
  entries and name tables are not; the OPEN exceptions are the `mods\` copies
  and root `x64e.rpf`, and inside `x64e.rpf` only `vehicles.rpf` is OPEN (the
  other 21 checked inner archives, incl. ped clip-sets such as
  `clip_anim@.rpf`, are NG even under an OPEN outer archive).
- Real YSC / GTA5.exe code: both executable `.text` sections of `GTA5.exe`
  (27.3 MB and 19.5 MB) are packed/encrypted on disk — entropy ≈ 8.0 in every
  sampled window, no plaintext code or opcode dispatch table, and REA
  decompilation timed out with no pseudocode (`docs/re/script_vm.md` §1). The
  engine VM is therefore a synthetic subset; resolving real opcodes/native
  dispatch needs an unpacked or runtime image. GTA5.exe audio/UI/network
  internals are likewise string-level only (`docs/re/audio_ui_network.md`).
- `.ycd` per-frame packed encoding (channel application, quantisation, bone
  mapping) and hash-map buckets: undecoded; the header parser landed
  (`69cdfa0`) and the 12 single-clip vehicle files in the OPEN
  `vehicles.rpf` are the readable ceiling (`docs/re/format-gaps.md` §1.7).
- Scaleform/Flash UI runtime: the engine implements a structured retained UI
  layer instead.
- RPF AES/NG decryption: needs an authorized key path (detection only today).
