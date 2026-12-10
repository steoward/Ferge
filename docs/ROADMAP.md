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

## In flight

Uncommitted work in the tree right now (verified with `git status --short`
at HEAD `90fcf58`):

- **Parallel software rasterizer** — `crates/render/src/rasterizer.rs`:
  row-strip parallel replay across worker threads with per-triangle constant
  hoisting; serial path unchanged for small/wireframe draws.
- **Prologue app loop wave** — `prologue/src/app.rs` plus expanded
  `prologue/tests/level_tests.rs` and `mission_tests.rs`: fixed 60 Hz
  simulation clock with presentation limiting, F5/F9 quick saves into
  per-mode slots, toast feedback, decaying rumble envelope.
- **Latest QA round (reports only)** — 16 untracked `docs/reviews/qa-*.md`
  reports (asset-pipeline, camera, csm, gta-assembly, master-bus,
  math-platform2, mission-weapons, net3, ped-animator, prologue-water,
  rage-reader2, rebinding, soft-deferred, state-machine, taa,
  terrain-integration). Their confirmed findings are queued under Next;
  nothing from them is merged yet.

## Session baseline (2026-12-09)

- HEAD `90fcf58` (`perf(asset): buffered RPF I/O, allocation-free hashed
  path lookup and decompressor sniffing`); previous roadmap sync `3ac7337`.
  The tree can be dirty during the wave (see In flight above).
- Last measured full suite: **1856 passing, 0 failed, 8 ignored** at
  `556d0ed` (`cargo test --workspace --no-fail-fast`, 52 test binaries;
  includes the local gitignored `gta_extract` test). The 1295 count at
  `69ac385` is superseded.
- Model resolution in this environment: `opencode/muse-ember-1.1-free` and
  `opencode/subq-savant-1.4-free` are the variants available on the opencode
  provider. The paid `opencode/muse-ember-1.1` is not used; Savant for
  builders, Muse Ember for reviewers/explorers.

## Next (ranked)

1. **CSM residuals** (`docs/reviews/qa-csm.md`, on `7fd052a`/`585eaae`/
   `a386bf4`): CSM-1 High — software cascade rasteriser drops triangles
   straddling the cascade depth range; CSM-2 caster clipping outside the
   receiver slice; CSM-3 `ShadowPass::execute` ignores cascade config /
   stale splits; CSM-4 CSM unreachable in shipped paths and parity scenes
   are single-cascade (wire it + add parity coverage); CSM-5 bias margin;
   CSM-6 uniform-audit gap; CSM-7 uncapped cascade counts (panic/truncation);
   lows CSM-8–17.
2. **Network authentication + net round-3 residuals**: decide the auth
   threat model, then signed/pinned identity + transcript binding,
   authenticated transport control/data, stateless HELLO cookie/rate-limit
   (`docs/reviews/security-net.md` #2–#5; no design doc has landed yet).
   `qa-net3.md`: F1 High — forged low-order HELLOs insert never-expiring
   Idle zombies (64 packets lock out clients; fix with the HELLO work);
   F2–F4 mediums (retransmit give-up latch, empty payloads, degenerate
   config); F5–F9 lows; plus security-net lows #12 sequence wrap,
   #13 zeroization, #14 fallible crypto wrappers, fuzz targets.
3. **Script-VM v2 residuals** (`docs/reviews/qa-vm-v2.md`): VM2-01 (High) —
   snapshot after a wait loses the pending wait; `restore_snapshot`
   boundary/frame/counter validation (VM2-02/07/08); exact int/float
   comparison beyond 2^53 (VM2-03); `run_with_budget(0)` wait destruction
   (VM2-04); `argc` frame expansion (VM2-05). Lows VM2-06/09–14 are
   explicit spec decisions.
4. **RAGE reader + GTA assembly residuals**: `qa-rage-reader2.md` F1 High —
   inflate error path Debug-formats the whole partial output (still present
   at `rage.rs:368`; `cef8ab0`/`90fcf58` did not touch it); F2 High —
   vertex channels read across the vertex boundary; F3 — unbounded
   `Vec::with_capacity(index_count)` before bounds validation (same root as
   `qa-gta-assembly.md` QA-GTA-02); F4–F7 mediums, F8–F14 lows.
   `qa-gta-assembly.md` remaining: QA-GTA-03 NaN bone quaternion, 04
   chassis-relative inconsistency, 07 LOD budget fallback, 08 one bad
   pointer truncates a LOD, 10 texture pairing, 11 scan validation,
   13 splitting edges (01/05/06/09/12 landed in `cef8ab0`).
5. **Asset pipeline QA remainder** (`docs/reviews/qa-asset-pipeline.md`,
   supersedes the qa-asset remainder): ptfx #1–2 mediums (misaligned-phase
   denormal curves beat the true curve; stale `pending` rule), #3–4 lows;
   ped #5–6, #8 mediums (index-only validity, orphan vertices, discarded
   material-only `decl` parts), #7, #9–10 lows.
6. **Prologue water/vehicle-visual residuals** (`qa-prologue-water.md`, on
   `2fa496a`): F1/F2 High — wave troughs drop below the snow mesh (moving
   dry stripes), foam band is ~12 m of milky margin with a hard rectangular
   edge; F6 High — resize recreation unreachable and unsafe if wired;
   F3–F5, F7–F9 mediums (shore colour step, material-state reset units,
   stale emissive uniforms, water TBN, per-frame allocations, unwired
   `wrecked` state); F10–F14 lows.
7. **Animation state machine + ped animator** (`qa-state-machine.md`,
   `qa-ped-animator.md`, both on `9fb6dfe`/`c16e8c4` — fix before wiring):
   state-machine F1 High (layer bone-count mismatch drops/leaks bones),
   F2–F5 mediums (wildcard livelock, missing-clip events, NaN parameters,
   all-ones upper mask); ped-animator F1 High (default aim mask = all
   bones), F2–F6 mediums (authored-bone guard no-op, invisible hip-fire,
   global cross-fade, rebuilt-per-frame machines, fallback bank), F14
   not wired into the game; plus `qa-animation.md` lows F9–F13.
8. **Vehicle v2 residuals** (`qa-vehicle-v2.md`, on `b681aec`): QA2-V01/V02
   High — wheel Euler instability below `v_crit`, brake-to-stop creep limit
   cycle at ±0.35 m/s; V03–V06 mediums (static load on sanitiser-legal
   configs, no reverse drive, construction-only sanitisation, ABS
   modulating the handbrake); V07–V10 lows (zero-drag top speed, TC flag
   latch, cosmetic gear ratios, low-speed slip reporting).
9. **Prologue camera residuals** (`qa-camera.md`, on `813cad5`): QA-C01/C03
   High (latent) — degenerate rail sticks at full weight, one NaN frame
   permanently poisons the rig; C02, C04–C07 mediums (non-finite view
   leak, look-at blend, degenerate view direction, rail validation/loop
   seam); C08 — rails/look-at have no production callers; C09–C18 lows.
10. **Master-bus + audio residuals**: `qa-master-bus.md` F1–F4 mediums
    (f32 coefficient quantization at low f/sr, jury-rule band replacement,
    EQ bypass click, disabled compressor meter/envelope), F5–F10 lows;
    `qa-audio-v2.md` remaining lows AV2-1 (`LowPass` panic, nyquist < 5),
    AV2-3 (doppler NaN), AV2-8 (`channels=0` admission), AV2-10 (partial
    trailing chunk), AV2-11/13/14 (raw-field/direction/`sample_at` edges);
    release-note intentional pitch and 1 m-reference changes (AV2-4/5).
11. **Mission/weapons residuals**: `qa-mission-weapons.md` F1 medium —
    checkpoint restart does not return applied recoil / reset camera aim;
    F3–F13 lows (checkpoint stats, trigger latch, companion fire into
    Getaway, pitch-clamp drift, latent semi/shot guards, undrained events);
    `qa-weapons.md` lows W06–W11 beyond `43179bc`; `qa-prologue-v2.md`
    lows F1–F6 (F5 test-driver gap partially covered by the in-flight
    test expansion).
12. **Foundations/math-platform/world-physics residuals**:
    `qa-math-platform2.md` F1 High — dropping the last `Arc<ThreadPool>`
    on its own worker self-joins and deadlocks; F2/F3 mediums
    (`parallel_for` panic path, scale-vs-singularity inverse test);
    F4–F15 lows. `qa-world-physics-v2.md`: V2-01 High (far-edge heightfield
    rays still miss), V2-03–V2-24 (sphere/box edges, i128 span overflow,
    plane broadphase cost, solver overshoot/substep coupling, sleep wake,
    streaming eviction, water non-finite edges). `qa-foundations.md`
    L1–L9 semantics remainder. `performance.md` also-rans (streaming
    rebuild/sort, `*_into` sampling APIs, cloth collision, BMP flush;
    RPF buffering and nav scratch reuse already landed).
13. **Render residuals beyond the CSM/TAA waves**: `qa-soft-deferred.md`
    beyond `9213033` — F2 per-fragment HashMap lookups, F7 per-vertex
    normalization drift, F8 non-finite pixels, F9 fog guard disagreement,
    F10 stale shadow maps, F11 deferred particle instancing unwired,
    F12 CPU skinned bind pose. `qa-taa.md` beyond `488be06`/`af2049b` —
    TAA-05 forward overlays bypass TAA/unjittered projection, TAA-07
    Halton/EMA bias, TAA-08 RGBA16F stall/ceiling, TAA-10 toggle dead on
    the forward path. `qa-render-final.md` leftovers F5 (fixed normal
    offset), F9/F10 (rasterizer equivalence claims), F11 (panic-safe
    restore), F12 (GL_CULL_FACE leak), F15 (dead API surface).
14. **Terrain-integration residuals** (`qa-terrain-integration.md` beyond
    `fd90c71`): F6 `raycast_level` distance units, F7 LOS fingerprint
    staleness (3-of-N heights), F8 half-cell marching misses thin features,
    F9–F14 lows (footprint clipping, spawn path, `GroundProbe` semantics,
    `rebuild_terrain` bounds/cost, NaN heights via pub fields).
15. **Input/rebinding residuals**: `qa-rebinding.md` F-01–F-06 mediums
    (capture collapses multi-key defaults, settings rewrite discards
    hand-edits/unknown `bind.*`, hard-coded F-key bypass, dead gamepad
    INI bindings), F-07–F-15 lows; `qa-input.md` remainder F5
    (sub-frame taps), F7 (unsanitised/unprimed mouse setters), F8
    (binding lifecycle), F9 (pub-field bypass).
16. **Lower queue**: GPU wrinkle/detail maps end-to-end — software
    texture-backed maps landed in `9213033`, but the GPU deferred pass
    still has only `u_surface_map` (no detail/wrinkle/texture units);
    `.ycd` remainder `qa-ycd.md` YCD-8–13 beyond `2f924d1` (RPF open
    allocation, pointer high-bits, public-API traps, name/duration
    edges); minimal 2-peer multiplayer in the Prologue (after net auth);
    docs residuals (`docs/render_frame.bmp` provenance, extraction-tool
    headers per `clean-room.md` RISK-3).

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
