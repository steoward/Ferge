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
- Post-`8cfc977` wave to HEAD (`a344530`..`8285ef5`, 39 commits minus the
  prior docs resync `3957221`, grouped): asset — GTA assembly
  recovery/fuzz-robustness test pin (`a344530`), PTFX clean-phase
  preference (`6ab91df`) and anchored-scalar demotion only (`12a17d9`),
  condvar async streamer with concurrent shutdown and panic-safe workers
  (`640c795`, the ASYNC-F1/F2 headline), RPF reader resync after I/O
  errors with backslash-edge normalization (`eff3218`), YCD count-mismatch
  reporting when clips were recovered (`70e8920`), hostile-input JSON/GLB/
  VFS/model/loader/texture hardening (`eb95f91` — its Mixamo GLB
  rejection was then Next item 1, fixed in the wave below), GTA XML
  converter bounding/validation with
  transactional publish (`98b959d`), NG-encryption reporting with scan
  skip (`00d419b`, the `prologue_scan` fix); render — orthographic
  cascade fitting with finite slice math (`a797657`), overflowing-
  projection rejection and wireframe clipping (`55f559e`), exact non-pow2
  texel mapping / GPU-mirrored bloom / alpha-preserving post (`96558ca`,
  the POST-PARITY-F1 headline), GL state restore with depth-blit guard
  and multi-cascade mirror (`72f1b65` — partial, Next item 4), screen
  unprojection inversion with `w=0` guard and tangent scratch reuse
  (`b675a5c`); core/world/physics/input/audio/net — checked foundation id
  allocation (`5e70b6f`), world camera-first eviction, deterministic load
  order and scale-safe water edges (`41aefc3`), non-finite audio play
  position rejection (`0102509`), physics edge-tolerance cap with substep
  pre-scan AABB caching (`64e6dd0`), modifier-chord tap latching
  (`a2d57a3`) and one-shot tap release (`36f5576`), gameplay save-slot /
  orientation / native-slot / raycast hardening (`9f3579b`), net sequence
  latch only when a payload needs a sequence (`3d6a0a0`), radio flag
  reconciled with the live voice table (`82ff5f6`), world time/weather/
  orbit-camera sanitisation (`52ac738`), non-minimal varint rejection at
  the reader (`8285ef5`); VM/prologue — implicit wheel spin, capped
  suspension and gear-aware vehicle drive (`211a54a`), checkpoint-stat
  reset on load and recoil re-base after a vehicle interval (`33fba0f`),
  retained VM waits across handoff with exact int/float comparisons and
  snapshot validation (`9f982ad`, the VM2-01 headline), wreck state /
  siren colour / closed wheel mesh / bounded handling reads (`85babc0`),
  split shore fields, transactional water resize, triangle foam and
  stable TBN (`605ad3f`, the WATER2-R1/R2 headline), radio bed / pause
  cache trust / siren ordering (`2bb52bc`), fresh audio occlusion rays
  with finite listener and radio voice priority (`5043b29`), bounded
  prologue BMP dims with diffuse fallback, duplicate-id routing and GLB
  validation (`7cc4797`), stopped camera rail dropped immediately
  (`668bcf9`), exact HUD star clipping with one finite policy and
  allocation reuse (`8cc115c`); net-auth/infra/docs — persistable shared
  TOFU pins with reportable HELLO failures (`8fd3f5b`, the NET-AUTH-F2
  headline), `ferge-routing` OpenCode plugin committed with dispatch
  docs (`4e12fd2`), RAGE format notes reconciled with code (`9f6af84`).
- Post-`8285ef5` wave to HEAD (`d0dc81e`..`3da867a`, 25 commits including
  the prior roadmap sync `d0dc81e`, grouped): asset — buffer 0 validated
  against the BIN chunk actually present (`2209574`), then bounded by
  the BIN payload exactly in both directions with a pinning test
  (`20fa163`, the Mixamo GLB headline; Next item 1), smart-streamer
  budget enforced and legacy RSC7 reader hardened (`659f09e`); render —
  caller's GL state restored and incompatible VAO binding dropped
  (`dd211c2` — partial, Next item 4), GL top-left fill rule in the
  rasterizer (`8dd98aa`) and the software G-buffer (`45e3984`),
  cascade/copy programs audited against resolved uniforms (`88d23a7`),
  light parameters sanitised and PBR shader math guarded (`68e5baf`);
  net/platform — atomic first-use pin decision and lossless pin
  persistence (`245d128`, Next item 2), f64 interest distances, hard
  entity cap and wrap-safe baseline history (`f40377f`), GL context
  state owned by the platform with balanced Win32 cursor/capture and
  validated symbol sizes (`3da867a`); prologue/world — minimap blips
  fed from the live mission (`4f9eaed`), pivot inside a collider
  resolved to its padded exit (`71c2e26`), stage-timed beat arming,
  fail-screen headlights and checkpoint reload (`a387b4d`), fallback
  wheels closed, baked headlights dropped and ground fields hardened
  (`ba56aa6`), look input split across fixed steps with a zero frame
  budget honoured (`7e61973`), pad merge/rumble/sensitivity sanitised
  and menu edges re-armed on load (`8b31fe9`), CLI dimensions bounded,
  smoke statistics validated and export contracts pinned (`a7fba75`),
  GroundProbe/driver-script/mission seams pinned by tests (`fb1a2f1`),
  detail/wrinkle maps carried to the deferred material with GL upload
  state restored (`bacf659`); docs — QA review set and net
  authentication design archived (`3d704ea`), README synced with HEAD
  and QA/benchmark reports archived (`8cb390a`), single-pixel SSAO
  parity residual recorded without relaxing thresholds (`0b00db8`),
  wave-8 QA review archived (`be75f9f`).
- Post-`3da867a` wave to HEAD (`c1edd1b`..`dd03c84`, 10 commits including
  the prior roadmap sync `5f8a629`, grouped): render/benchmark —
  top-left rule applied to the software shadow-depth rasterizer
  (`c1edd1b`, wave10-verified except the S1 epsilon residual in Next
  item 23); surface-identity mismatches excluded from the SSAO parity
  buckets without relaxing thresholds (`182e6a9`, wave10 B1/B2 residuals
  in item 23; the Blocked SSAO bullet is now marked RESOLVED via
  `670aaff`); prologue — forward fallback's missing detail inputs
  documented and pinned (`b799475`, wave10 D1 Low), then detail and
  wrinkle maps carried through the forward PBR path (`a25cffd`,
  subject/stat + HEAD grep only, post-wave10, no QA review yet);
  inventory trigger re-base on switch, holstered fire cap and reload
  cancel events (`f18934d`, wave10-verified except I1/I2 in item 9);
  inventory wired into the mission with a versioned save payload
  (`bf89fea`, subject/stat + HEAD grep only, post-wave10, no QA review
  yet); docs — prior roadmap resync to `3da867a` (`5f8a629`),
  SSAO-resolved marker (`670aaff`), wave-9 QA review archived
  (`90d67a8`), wave-10 QA review archived (`dd03c84`).

## In flight

Tree state at this sync (verified with `git status --short` at HEAD
`dd03c84`, 2026-12-11, before this sync's own edits): **clean** — no
modified and no untracked files.

- **This sync's own edits** — `docs/ROADMAP.md` (modified) and
  `docs/reviews/roadmap-sync-4.md` (new) appear in `git status` after
  this sync runs; they are uncommitted until their owner commits them
  and are not claimed as merged.
- Everything the previous sync listed as in flight has since landed:
  its own roadmap edits and report in `5f8a629`, the concurrent
  `src/bin/benchmark.rs` modification as `182e6a9` (with the Blocked
  SSAO bullet marked RESOLVED in `670aaff`), and the post-snapshot
  HEAD advance (`c1edd1b` onward) is reconciled in this sync's Done
  range.
- Everything the previous syncs listed as untracked is now tracked,
  including the wave-9 review (`90d67a8`) and the wave-10 review
  (`dd03c84`). A clean clone now carries them.

## Session baseline (2026-12-11)

- HEAD `dd03c84` (`docs: archive the wave-10 QA review`);
  `git log --oneline 3da867a..HEAD` is the 10-commit range reconciled
  above (including the prior roadmap sync `5f8a629`). Previous roadmap
  sync `5f8a629` (at `3da867a`, report
  `docs/reviews/roadmap-sync-3.md`); the 1856-test baseline was
  recorded by `19d622c`. The tree was clean at this sync (see In
  flight above).
- Last measured full suite: **1856 passing, 0 failed, 8 ignored** at
  `556d0ed` (`cargo test --workspace --no-fail-fast`, 52 test binaries;
  includes the local gitignored `gta_extract` test) — this remains the
  last *measured full-suite* count, and no newer full-suite passing count
  is claimed at `dd03c84`. This sync ran no full suite, and `#[test]`
  attribute counts are not passing counts. The 1295 count at `69ac385`
  is superseded.
- Full suite currently passes; no newer passing count is claimed here.
  The two failing targets behind the earlier not-green note are both
  fixed: the skinned GLB rejection by `2209574`/`20fa163` (Next item 1)
  and `prologue_scan` by `00d419b`. The green claim is the
  leader-reported result at this sync, not a count measured by this
  sync. The Blocked SSAO bullet is now marked RESOLVED
  (`182e6a9`/`670aaff`) and is unchanged by this sync.
- Model variants (2026-12-09 session note, environment state only): the
  session then used `opencode/muse-ember-1.1-free` /
  `opencode/subq-savant-1.4-free`. The routing plugin is now tracked
  (`.opencode/plugins/ferge-routing/`, `4e12fd2`), but no tracked
  OpenCode config in this repo verifies current model availability; do
  not treat this as a repo fact.

## Next (ranked)

Re-audited 2026-12-11 against HEAD `dd03c84`
(`git log --oneline 3da867a..HEAD`, 10 commits including the prior sync
`5f8a629`), `backlog-consolidated.md` (snapshot at `556d0ed`), the
wave-6/7/8 QA reports and the wave-9/wave-10 reports
(`qa-wave9-merges.md`, on `be75f9f..3da867a`; `qa-wave10-merges.md`, on
`3da867a..f18934d`). Item numbering is retained from the previous sync
for cross-reference stability; severity labels below are the current
ones, so read the labels, not the position. Headlines merged since the
last sync are pruned from Next and in Done: inventory wired into the
mission with a versioned save payload (`bf89fea` — wave10 I1/I2
residuals remain, item 9), inventory trigger re-base on switch /
holstered fire cap / reload-cancel events (`f18934d`, wave10-verified
except I1/I2, item 9), detail/wrinkle maps carried through the forward
PBR path (`a25cffd` — the wave-8 forward-fallback headline is pruned;
scalar authoring/sanitisation Lows remain as re-audits, items 16/23),
top-left rule in the software shadow-depth rasterizer (`c1edd1b`,
wave10-verified except S1, item 23) and the SSAO parity
surface-identity exclusion (`182e6a9`, thresholds unchanged — the
Blocked bullet is now marked RESOLVED via `670aaff` and is unchanged
here; wave10 B1/B2 residuals remain, item 23). The four commits the
previous sync flagged as having no wave QA (`659f09e`, `68e5baf`,
`f40377f`, `3da867a`) are now wave-9-reviewed: their verified
headlines stay in Done and their wave-9 residuals are named in items
12, 14, 22, 23 and 26 below. Two merged commits have no wave QA
review yet (`a25cffd`, `bf89fea`, both after the wave-10 point
`f18934d`): their Done entries are subject/stat plus HEAD grep only
and their remainders below are re-audit items, not verified fixes or
verified-open defects. Only the named remainders below are still
queued — do not treat the original QA severities of pruned headlines
as untouched.

1. **GLB loader residuals (Low, wave8 L1–L5) — Mixamo headline DONE**:
   `2209574` validated buffer 0 against the BIN chunk actually present
   (Mixamo loads again; wave7 ran the skinned tests green on the local
   assets) and `20fa163` then bounded uri-less buffer 0 by the BIN
   payload exactly in both directions with a pinning test (wave8
   verified: no High/Medium in `20fa163`). Remaining Lows at the wave8
   review (loader untouched since, per-file log): the validator's `uri`
   gate disagrees with the decoder (`crates/asset/src/loader.rs:485`
   vs `:598-612`, L1); a second uri-less buffer loads but can never be
   decoded (L2); the returned document still carries the understated
   `buffers[0].byteLength` (L3); the new test pins the bound but not a
   tail read or the `end == binary_len` boundary (L4); and the comment
   above the bound is duplicated/partly stale (L5). (Related Medium,
   still open: item 5, byteStride.)
2. **Net TOFU residual — atomic/pin-drop headlines DONE, INI
   uppercase-prefix drop still open (High, wave6 F1; carried
   NET-AUTH-F1)** (`qa-wave6-merges.md`, `qa-wave5-core.md`): `245d128`'s
   atomic `check_and_store` (compare-and-pin under one lock, loser
   fails closed and wipes its key) and the lossless INI hex round-trip
   for encoder-produced pins are verified sound in wave6 deep-dive A —
   the wave5 race (F1) and corrupt-pin drop (F3) headlines are pruned.
   Remaining: (F1, High) the `[net]` reader requires the literal
   lowercase `known_host.` prefix
   (`crates/platform/src/settings.rs:321-332` at wave6), so hand-edited
   `KNOWN_HOST.`/`Known_Host.` lines fall through, match nothing and
   downgrade the host to first-use trust — strip the prefix
   case-insensitively and add a mixed-case regression test (no later
   commit touches `settings.rs`, per-file log). Still carried:
   NET-AUTH-F1, no production Ed25519 identity
   (`crates/net/src/auth.rs:19-22` at HEAD, rechecked this sync);
   plus wave5 L6 (Low, reportable-HELLO blind spot at session id 0 /
   table admission at that review — re-audit against `245d128`, whose
   `session.rs` changes shifted the old line refs).
3. **PTFX anchored-curve mirror defect (Medium, wave3-render-asset M1)**:
   `12a17d9` fixed the wave2 demotion (`6ab91df`) false positive, but the
   start-order rule (`crates/asset/src/ptfx.rs:846-859` `scalar_run_demotes`,
   used `:942`, phase break `:951-953`) now lets a false Vec3 curve that
   starts one float before a genuine scalar run swallow that run
   (scalar filtering `:423-428`). Score by scalar coverage / keep
   searching the phase instead of a start-order veto; add the
   shifted-layout fixture from the wave3 report. No commit in
   `8285ef5..HEAD` touches `ptfx.rs` (per-file log), so this is
   unchanged at HEAD.
4. **GL state restore incomplete (Medium, wave6 F3 + wave3 M2; Low L8)**:
   `dd211c2` dropped the frame's owned VAO binding, but wave6 F3
   verified the guard still restores only `GL_CULL_FACE`
   (`crates/render/src/gpu_deferred.rs:2068-2080`) while draws through
   `bind_vertex_layout` (`:5292-5325`) overwrite attrib pointers/enabled
   bits in whatever VAO the caller bound — no `glBindVertexArray`
   remains in the file at HEAD (rechecked this sync) — corrupting a
   non-zero caller VAO (latent for the prologue, which enters with
   VAO 0). The earlier M2 frame leaks are untouched by `dd211c2`:
   FBO/viewport/program/blend/depth/clear state clobbered by the frame
   and `ensure_cascade_targets` binding/leaving state before the guard
   (called `:2050` at HEAD; binds in `:2699` onward), so the old
   RENDER-FINAL F12 cull leak is still only partly closed — bind VAO 0
   for the frame and restore the caller's VAO (or document/assert a
   VAO-0 precondition), move cascade setup inside the guard, and
   capture/restore draw+read FBO, viewport, program and active unit
   (or document the leaked final state as contract). L8: 
   `with_depth_readback` (`:5243` at HEAD) restores only on the happy
   path and `read_point_shadow_face(face)` (`:2946`) is unchecked.
   The separate prologue texture-upload restore landed in `bacf659`
   (wave8-verified) and is not this item.
5. **glTF byteStride blindness + texture rect overflow (Medium,
   wave3-render-asset M4/M3)** unchanged by this wave (`2209574`/
   `20fa163` touched only the buffer-0 bound; `texture.rs` is untouched
   in `8285ef5..HEAD`): the loader validator and `accessor_bytes`
   ignore `bufferView.byteStride` — parsed at
   `crates/asset/src/loader.rs:121` (HEAD, rechecked this sync) but
   never used — so interleaved accessors are under-checked and misread
   as contiguous (accessor check `:508-544`, decoder `:598-612` at the
   wave8 review); and `eb95f91`'s checked arithmetic missed
   `fill_rect`/`blend_rect` ends and the BMP-export index, which still
   overflow `u32` on hostile dims (`crates/asset/src/texture.rs:127-146,263`,
   reached via `draw_text` `:184-190`). Fix with strided-footprint
   validation / deinterleave-or-reject, and `saturating_add`/`usize`
   rect and index math.
6. **Script-VM wait residuals (Medium wave4 VM-W1/VM-W2; Low VM-W3)**:
   the `9f982ad` manager/fiber wait retention is verified sound, but
   (W1) `restore_snapshot` into a VM already inside a live `ScriptFiber`
   silently loses the restored wait — the fiber's private
   `wait_condition` is never resynced and overwrites it next tick
   (`crates/gameplay/src/script.rs:138-205`, `:1903-1916`), and
   (W2) nonzero `run()`/`run_with_budget()` clears `active_wait`/
   `pending_wait` unconditionally (`:1510-1518`) and resumes past a
   retained wait, unlike `tick` (`:1448-1476`). W3 (Low): snapshot
   validation accepts impossible waits (`Seconds(NaN/inf)`, `Frames(0)`)
   and rejects the saturated counter its own live VM can produce
   (`:1920-2073`, `:1530`, `:1948-1952`). Add a fiber/manager-level
   restore that resyncs `wait_condition`; make `run` honour waits.
   No commit in `8285ef5..HEAD` touches `script.rs` (per-file log), so
   this is unchanged at HEAD.
7. **Prologue vehicle residuals (Medium wave4 VEH-1/VEH-2; Lows
   VEH-3–VEH-6)**: (VEH-1) the destroyed branch of `Car::drive` returns
   before the yaw sync and kerb bounds the normal path performs, freezing
   a sliding wreck's heading and letting it leave the road
   (`prologue/src/vehicles.rs:441-454` vs `:466-471,490-504`); (VEH-2,
   latent — production callers pass `ground_y=0`) `ground_y` moves only
   the light pool/siren, not the car body/wheels (`:625` anchor `y=0`,
   pool `:980`, siren `:1078`). Lows: `wrecked` sync timing (`:1024`),
   unbounded re-read in the "bounded" handling read
   (`prologue/src/handling.rs:109-118` vs `load:78-86`), NaN
   throttle/steer + odometer precision (`vehicles.rs:438-459,817-819`),
   and the per-frame unused wheel mesh build (`:876,888-890`).
   `vehicles.rs` is untouched in `8285ef5..HEAD`; `ba56aa6`'s fallback
   wheel closure/headlight drop is in `geom.rs`/`level.rs` (wave6
   verified the enclosed fallback cylinders) and does not address
   VEH-1/VEH-2.
8. **NG archive plaintext edge (Medium, wave5 F2)**: real NG archives
   now correctly report encryption (`00d419b`, `prologue_scan` passes on
   the local install), but a crafted NG archive whose ciphertext root
   word equals the directory ident `0x7FFFFF00`, or with
   `entry_count=0`, still parses `Ok` and exposes fabricated entries via
   the listing APIs — the encryption branch sits inside the
   not-a-directory / non-empty checks (`crates/asset/src/rpf.rs:367,421,476-487,563-592,600-624`).
   Fix: return `UnsupportedEncryption` immediately after the header read
   when `!encryption.is_unencrypted()`, before TOC parse. No commit in
   `8285ef5..HEAD` touches `rpf.rs` (per-file log).
9. **Weapon inventory residuals — headlines DONE, wave10 I1/I2 remain**
   (`qa-inventory.md`; `qa-wave10-merges.md` I1/I2): `f18934d` landed
   the trigger re-base on switch (`reset_trigger_for_switch`,
   `prologue/src/weapons.rs:626`, called from `switch_to_inner`
   `:874,897,900` at HEAD, rechecked this sync), the holstered
   fire-debt cap and reload-cancel events (`ReloadCancelled`
   `:340,490`), all wave10-verified except the two residuals below;
   and `bf89fea` wired the inventory into the mission with a
   versioned save payload (INVENTORY-F9 pruned: `mission.inventory`
   at `prologue/src/mission.rs:274`, capture/restore `:155,179`,
   app-side pack/unpack at `prologue/src/app.rs:1653,1675` at HEAD
   by grep; subject/stat only, post-wave10, no QA review yet).
   Remaining: wave10 I1 (Medium) — the re-base is mode-asymmetric:
   an Auto weapon held through a switch still fires with no fresh
   press, and a Semi's first press after a switch made with the
   trigger up is eaten until a released poll (`weapons.rs:626-630`
   sets the latch unconditionally; `:578-581` dispatch at wave10);
   thread the held state through the switch (`sync_trigger`) and
   gate Auto after a switch, with both regression tests. Wave10 I2
   (Medium, pre-existing/retained) — a zero-grant pickup is still
   consumed and emits `Pickup { ammo: 0 }`
   (`WeaponPickup::try_collect` `weapons.rs:1112` at HEAD), so the
   documented contract at `:341-347` stays false at saturation;
   return `None` before consuming when `granted == 0 && ammo > 0`.
   `bf89fea`'s wiring changes the callers of this API, so re-audit
   I1 against that wiring without asserting it fixed.
10. **HUD extras residual (High HUD-F01/F-06 residual; blips headline
    DONE)** (`qa-hud.md`): core wiring landed in `aee0af8`, exact star
    clipping / one finite policy in `hud.rs` in `8cc115c`, and minimap
    blips are now fed from the live mission (`4f9eaed`:
    `mission_blips` at `prologue/src/app.rs:802,1228` at HEAD,
    rechecked this sync — the old hard-wired `blips: &[]` is pruned).
    Remaining at HEAD: `wanted_exact` is still cast from the integer
    mission wanted (`app.rs:1292` `mission.wanted as f32`) so fractional
    stars stay unreachable from the mission, and hit markers still
    carry no headshot flag (`app.rs:1300` `extras.hits.hit(false)`,
    with the no-headshot-flag comment at `:1295-1297`). Wave6 F7 (Low):
    `push_blip` (`app.rs:1216-1220` at HEAD) validates the source but
    not the anchor or the difference, so a non-finite anchor collapses
    every blip onto the minimap centre. Re-audit `qa-hud.md`
    F-06/F-09–F-19 against `aee0af8`/`76df370`/`8cc115c`/`4f9eaed`,
    plus wave2 F8 (Low: HUD animations ageing during pause / dt
    consumed on undrawn frames, at that review); plus wave5-prologue
    M-01 (Medium: the `8cc115c` claim "a steady HUD allocates nothing
    per frame" (`prologue/src/hud.rs:3-7`) is false at the command
    layer — retained text still clones per layout
    (`prologue/src/ui.rs:605-610,891-896,903-911,2583-2590`; panel
    paths `hud.rs:1302-1316,1355-1365` at that review; `hud.rs`/`ui.rs`
    untouched in `8285ef5..HEAD`) — and its L-01–L-03
    finite-policy/allocation Lows.
11. **CSM residuals — RESYNCED** (headline CSM-1–CSM-4 addressed by
    `4ae81cc`, `888aab1`, `556d0ed`, further advanced by orthographic
    cascade fitting / finite slice math (`a797657`) and the multi-cascade
    mirror (`72f1b65`); no CSM item remains in the
    `backlog-consolidated.md` Top 20 at `556d0ed`) (`docs/reviews/qa-csm.md`,
   on `7fd052a`/`585eaae`/`a386bf4`).
   Remaining: wave7 F3 (Medium) — the `88d23a7` cascade/copy audit
   validates a hybrid program, not the shipped cascade variant
   (`crates/render/src/shader.rs:2005-2093` at wave7: only the first of
   the generator's three replacements is applied, so typos in the
   cascade-layer/shadow-factor bodies and a failed call-site replace
   pass it), and F8 (Low) — the "lists every shipped program" test is
   tautological for additions (`shader.rs:1970-1995` at wave7); plus
   re-audit CSM-5 bias margin, CSM-7 uncapped cascade counts and lows
   CSM-8–17 against `4ae81cc`/`888aab1`/`556d0ed`/`a797657`/`72f1b65`/
   `88d23a7`; only items still reproduced in merged HEAD stay queued.
   The GL caller-state half is item 4 above.
12. **Network round-3 / security-net residuals beyond item 2 — PARTLY
    RESYNCED** (zombie-session HELLO fix `52873b8`, authenticated
    handshake v2 `5aad55e`, fail-closed sequence/crypto hardening
    `b886f03`, sequence latch only when a payload needs a sequence
    `3d6a0a0`, non-minimal varint rejection `8285ef5`; the TOFU-persistence
    and Ed25519-identity headlines are item 2 above).
   Done above: transcript binding / identity signatures (auth v2), the
   `qa-net3.md` F1 zombie HELLOs, persistable shared TOFU (`8fd3f5b`).
   Remaining: stateless HELLO cookie/rate-limit
   (`docs/reviews/security-net.md` #2–#5; the design note is now tracked
   at `docs/design/net-authentication.md` via `3d704ea` and superseded
   in part by `5aad55e`), `qa-net3.md` F2–F4 mediums as rechecked
   against `52873b8`/`b886f03`/`3d6a0a0`, F5–F9 lows, wave2 F14 /
   wave3-core F2 lows around the sequence latch (payload re-queued on
   latch has no extraction path; post-latch `queue()` error variant),
   and security-net lows #13 zeroization, #14 fallible crypto wrappers,
   fuzz targets. `f40377f` is now wave-9-reviewed: f64 interest
   distances, the hard entity cap and step-by-step tick wrap are
   verified sound, with wave9 L5 (Low) remaining — serial arithmetic
   cannot represent jumps of ≥ 2^31 ticks, and `oldest_tick`/`latest`
   still expose raw ticks inviting plain `<` comparisons
   (`crates/net/src/snapshot.rs:306-342` at wave9). Re-audit the
   #12 sequence-wrap item against `f40377f` plus L5; no production
   `BaselineHistory` caller exists in-tree at the wave9 review.
13. **Script-VM v2 lows / spec decisions — HEADLINE DONE** (`9f982ad`
    retains waits across handoff (VM2-01), exact int/float comparison
    beyond 2^53 (VM2-03), `run_with_budget(0)` no-op (VM2-04), `argc`
    fault instead of frame expansion (VM2-05) and snapshot validation
    (VM2-02/07/08); wave4 verified the manager/fiber path sound, with
    the W1/W2/W3 remainders in item 6 above) (`docs/reviews/qa-vm-v2.md`).
   Remaining: re-audit lows VM2-06/09–14 (explicit spec decisions) and
   wave4 VM-W3 (item 6) against `9f982ad`; do not treat VM2-01–VM2-05
   as still open. `script.rs` hardening also landed in `9f3579b`
   (save slots / native slots / raycasts); no commit in
   `8285ef5..HEAD` touches `script.rs`.
14. **RAGE reader + GTA assembly residuals — RESYNCED** (F1–F3 addressed
    by `c559880`; GTA assembly recovery/fuzz robustness pinned in
    `a344530`; hostile-input asset hardening in `eb95f91` and prologue
    BMP/GLB validation in `7cc4797` — their new defects are items 1
    and 5 above).
   Done above: `qa-rage-reader2.md` F1 bounded inflate, F2 per-format
   vertex channels, F3 capped reservations (`c559880`), and GTA QA-08
   LOD slots kept on bad pointers (`8d49bb7`). Remaining: re-audit
   `qa-rage-reader2.md` F4–F14 and `qa-gta-assembly.md`
   QA-GTA-03/04/07/10/11/13 (01/05/06/09/12 landed in `cef8ab0`) against
   merged HEAD, plus wave3-render-asset L1/L2/L5/L6 asset lows (JSON
   `get_usize` defaults, BMP final-row padding, VFS ADS components,
   RPF slow-path duplicate choice). The legacy RSC7 reader was further
   hardened in `659f09e`, now wave-9-reviewed: the entry-count bound,
   null/length/decompression-cap fixes are verified, with wave9 M7
   (Medium) remaining — `bounded_entry_count` bounds iterations, not
   output memory, so duplicate geometry pointers can amplify a small
   input into multi-GiB of retained copies (`crates/asset/src/rsc7.rs:853-856,882-894,934-946`
   at wave9) — plus wave9 L4 (Low, `to_indices` padding heuristic
   misreads padded u16 buffers as u32, `:539-553` at wave9).
   Re-audit the RSC7/reader remainder against `659f09e`/`eb95f91`.
15. **Asset pipeline QA remainder — PARTLY RESYNCED** (PTFX/ped fixes in
    `2177434`; wave2 PTFX F1 addressed by `6ab91df`, its mirror defect is
    item 3 above; `gta.rs`/`ptfx.rs` are committed at HEAD — re-audit the
    `qa-asset-pipeline.md` remainder against merged HEAD)
    (`docs/reviews/qa-asset-pipeline.md`, supersedes the qa-asset
   remainder): ptfx #3–4 lows; ped #5–6, #8 mediums (index-only
   validity, orphan vertices, discarded material-only `decl` parts),
   #7, #9–10 lows. The old ptfx #1–2 mediums are superseded by wave2 F1
   (`6ab91df`/`12a17d9`) and wave3 M1 (item 3); do not treat them as
   untouched. Neither `gta.rs` nor `ptfx.rs` is touched in
   `8285ef5..HEAD`; the loader headline that fed this queue is now
   item 1 above.
16. **Prologue water residuals — RESYNCED** (headline water fixes in
    `0ddbd84`; split shore fields, transactional resize, triangle foam
    and stable TBN in `605ad3f` — the WATER2-R1 foam and WATER2-R2
    resize-transaction headlines; `render.rs` is committed at HEAD)
    (`qa-prologue-water.md`, on `2fa496a`; `qa-prologue-water2.md`).
   Done above: `0ddbd84` surface-above-ground, distance foam with edge
   fade, continuous shore tint and full material-state restore, and the
   `605ad3f` wave above. Remaining: re-audit `qa-prologue-water.md`
   F3–F5, F7–F14 and `qa-prologue-water2.md` R3–R7 against
   `0ddbd84`/`605ad3f` and merged HEAD; prologue-vehicle residuals are
   item 7 above, not here. `bacf659`'s `render.rs` touch is the
   texture-upload/water-normal block, not the water surface logic:
   wave8 L10 (Low) flags its stale comment and redundant PACK reset/
   duplicate mipmap generation (`prologue/src/render.rs:816-835` at
   wave8). The forward-PBR detail/wrinkle carrying (`a25cffd`) is a
   render.rs touch in the forward path, not this water logic; its
   residuals are item 23.
17. **Animation state machine + ped animator — RESYNCED** (no commit in `8285ef5..HEAD` touches animation (the Mixamo clip *loading* fix is the asset loader, item 1, not this state machine); headline fixes in
    `8381677`/`e61d360`, asserted in `dc1005c`, edge fixes in `ca0e581`;
    re-audit `qa-state-machine.md`/`qa-ped-animator.md`/`qa-animation.md` lows).
   Sources `qa-state-machine.md`/`qa-ped-animator.md` (on
   `9fb6dfe`/`c16e8c4`) and `qa-animation.md`. Done above: bone-count layer
   mismatch, aim-mask authorship and event semantics (`8381677`, `e61d360`).
   Remaining: re-audit the mediums/lows in those three reports (incl.
   ped-animator F14 production wiring) against merged HEAD; no headline
   High from those reports is carried as untouched here.
18. **Vehicle v2 re-audit — HEADLINE SUBJECT DONE in `211a54a`**
    (`crates/gameplay/src/handling.rs` is committed at HEAD; merged
    subject: implicit wheel spin, capped suspension and gear-aware
    drive) (`qa-vehicle-v2.md`, on `b681aec`).
   Remaining: recheck QA2-V01/V02 (High: wheel Euler instability below
   `v_crit`, brake-to-stop creep cycle) and V03–V10 (mediums V03–V06,
   lows V07–V10) against `211a54a` before treating any as still open;
   this sync does not assert each V-item individually fixed. No commit
   in `8285ef5..HEAD` touches `crates/gameplay/src/handling.rs`
   (`ba56aa6`'s wheel work is prologue `geom.rs`, not this file).
   Prologue vehicle residuals found in wave4 are item 7 above.
19. **Prologue camera residuals — RESYNCED** (`668bcf9` drops a stopped rail immediately, wave2 F13; rail/NaN/look-at hardening landed
    in `c57e311`; library-only rails documented in `d4b69e6` — re-audit the
    remaining `qa-camera.md` lows, incl. C08 production callers). Source
   `qa-camera.md` (on `813cad5`). Done above: QA-C01/C03 rail termination and
   NaN boundary, C02/C04–C07 look-at/validation (`c57e311`), C08 documented
   library-only (`d4b69e6`). Remaining: C09–C18 lows plus wave5 render-camera L1/L2 (zero-width viewport poisoning the projection; unprojection non-finite input / behind-camera `w<0` edges — `crates/render/src/camera.rs:27-33,116-121,146-173`) rechecked against merged
   HEAD, plus any production rail callers if wanted; and the distinct
   `ow-world` orbit rig (not the prologue camera): the wave5-prologue
   M-02 Medium headline (pivot starting inside a collider) is DONE in
   `71c2e26` (padded-exit resolution, wave6-verified except F5).
   Remaining: wave6 F5 (Low) — the escape distance is not rechecked
   after the `+1e-4`/`max(min_distance)` adjustment
   (`crates/world/src/camera.rs:237-263` at wave6; `camera.rs` untouched
   since `71c2e26`) — plus L-04–L-07 Lows re-audited against `71c2e26`
   (yaw-sum overflow, vehicle-mode base capture/restore overwriting
   manual tuning, pivot-sum overflow, up-vector pop at the pole), and
   the environment `TimeOfDay::total_seconds` overflow Low (wave5-core
   L5 / wave5-prologue L-08, `crates/world/src/environment.rs:68-70`;
   `environment.rs` untouched in this range).
20. **Master-bus + audio residuals — RESYNCED** (`0102509` non-finite play positions, `5043b29` fresh occlusion rays / finite listener, `82ff5f6` radio-flag reconciliation landed; master-bus F1–F4 addressed by
    `bbbe58e`/`a1ff76f` and raw-field sanitisation by `cf07146`; re-audit
    `qa-master-bus.md`/`qa-audio-v2.md` lows against those). Done above:
   `qa-master-bus.md` F1–F4 (`bbbe58e`, `a1ff76f`). Remaining: re-audit
   `qa-master-bus.md` F5–F10, wave3-core F8/F9 Lows (non-finite rejection documented on only one play entry point; `u32` sound/voice/zone id counters still wrap — `crates/audio/src/audio_system.rs:183-189,371-376,807-813`) and `qa-audio-v2.md` lows AV2-1, AV2-3, AV2-8,
   AV2-10, AV2-11/13/14 against `bbbe58e`/`cf07146`; AV2-4/5 are documented
   intentional pitch/reference changes; plus wave5-prologue L-09 (Low,
   latent: a paused radio bed spawns a second voice on `start_radio`,
   `prologue/src/audio.rs:988-1009`, liveness in
   `crates/audio/src/audio_system.rs:656-660`). No audio-crate or
   `prologue/src/audio.rs` file is touched in `8285ef5..HEAD`.
21. **Mission/weapons residuals — PARTLY RESYNCED** (checkpoint weapon stats,
    trigger rebase and event drain landed in `f1f3552`, checkpoint-stat reset on load and recoil re-base after a vehicle interval landed in `33fba0f` (wave2 F3/F7); stage-timed beat arming, fail-screen headlights and checkpoint reload of an in-progress reload landed in `a387b4d` (wave6 deep-dive B verified all three sound, no counted defect — those items are pruned), and `fb1a2f1` pinned the driver-script/mission seams; re-audit the lows
    below against it). Remaining: re-audit `qa-mission-weapons.md` F1/F3–F13
   (checkpoint/recoil/trigger/event items as affected by `f1f3552`/`33fba0f`),
   `qa-weapons.md` lows W06–W11 beyond `43179bc`, and `qa-prologue-v2.md`
   lows F1–F6 against merged HEAD (checkpoint items as affected by `a387b4d` too; `weapons.rs` was touched by `f18934d` in this range, and `bf89fea` wired the inventory into the mission with a versioned save payload — subject/stat only, post-wave10, re-audit its snapshot/restore/versioning seams). The inventory API residuals are item 9, not here.
22. **Foundations/math-platform/world-physics residuals — PARTLY RESYNCED**
    (thread-pool/Mat4 F1 fixed by `12e291d`/`e710259`; checked foundation ids `5e70b6f`, world camera-first eviction / deterministic load order `41aefc3`, physics edge-tolerance cap with substep AABB cache `64e6dd0`, save-slot/orientation hardening `9f3579b`; far-edge heightfield
    V2-01 fixed by `f3795cb` — re-audit the V2-03+ remainder against it; platform GL-context/Win32/symbol-size ownership landed in `3da867a`, now wave-9-reviewed: same-thread context preservation, cursor balance, never-captured release guard and the symbol-size check are verified sound, with wave9 H1 (High) remaining — `Library::get_symbol` is still a safe fn that `transmute_copy`s a code address into any same-size type, so safe code can build a `Box<T>`/`&T` from a function address (`crates/platform/src/library.rs:54-82` at wave9; make it `unsafe` or sealed-trait bound) — plus wave9 M1/M2 (Medium: GL context ownership is thread-local while `NativeWindow` is `Send + Sync`, `window.rs:363-364,908-965,1310-1339`; mouse-capture release is a per-window bool, not system capture ownership, and Drop leaves the cursor clipped, `:1094-1117,1310-1355`) and wave9 L6 (Low: process-wide cursor-hide bool vs thread-local `ShowCursor` counter, `:358,1051-1071`) at wave9; its `settings.rs` pin half is item 2.
   Done above: `qa-math-platform2.md` F1 pool self-join (`12e291d`), F2
   panic-safe `parallel_for`, and world-physics V2-01 (`f3795cb`). Remaining:
   re-audit `qa-math-platform2.md` F3–F15, `qa-world-physics-v2.md`
   V2-03–V2-24 (incl. V2-08/V2-11 plane broadphase/substep events, wave2 F10/F11 lows as affected by `64e6dd0`, and wave3-core F4–F7 world Lows — streaming NaN camera unloads all chunks, saturating memory accounting, terrain HashMap-order overlap picks, water `surface_height` overflow — from the
   backlog Top 20), `qa-foundations.md` L1–L9, wave3-core F3 Low (undocumented `u64` id-exhaustion panics on four public entry points), and the `performance.md`
   also-rans (streaming rebuild/sort, `*_into` sampling APIs, cloth
   collision, BMP flush) against merged HEAD.
23. **Render residuals beyond the CSM/TAA/post waves** (rasterizer overflow rejected in `55f559e` (wave2 F2); exact non-pow2 post texels in `96558ca` with wave3 L3/L4 lows — `nearest_texel` u64-overflow comment `crates/render/src/deferred.rs:2560-2570`, quarter-mip f32 taps `:2653-2664`; re-audit rasterizer items
    against `48ccce2` and panic-safe restore `a7109ce`; the top-left fill
   rule itself landed in `8dd98aa`/`45e3984` but wave6 F2 (Medium) found
   the f32 epsilon band both-rejects shared-edge pixels at realistic
   coordinates (`crates/render/src/deferred.rs:2344-2351`,
   `crates/render/src/rasterizer.rs:1456-1463` at wave6; `rasterizer.rs`
   untouched since, `deferred.rs` touched again by `c1edd1b` below) and
   F4 (Low) found the software shadow-depth rasterizer was not migrated
   to the rule (`deferred.rs:2534` at wave6) — that migration headline
   is DONE in `c1edd1b` (wave10-verified core logic), with wave10 S1
   (Medium) remaining: the shadow-depth rasterizer inherits the same
   f32 epsilon both-reject hole at shadow-map coordinates, leaving
   one-texel light-leak pinholes along caster edges
   (`deferred.rs:2344-2351,2531-2548` at wave10; evaluate `edge()` in
   f64 or scale the epsilon, with a ≥1024-coordinate regression test);
   light-parameter sanitisation/PBR shader guards landed in
   `68e5baf`, now wave-9-reviewed (builder sanitizers verified;
   wave9 M3 Medium — sanitizers bypassable via pub light fields,
   consumers do not re-sanitize, `light.rs:49-63` /
   `deferred.rs:1926-1950` at wave9; M4 Medium — GLSL bone-index
   clamp converts NaN/huge floats to int before clamping,
   `pbr_pipeline.rs:71-74`; M5 Medium — GLSL `non_negative` passes
   `+inf` through, `:180-182`; L1/L2 Lows — component-wise direction
   fallback and `safe_normalize` length thresholds, `:32-38,58-61`);
   and `bacf659`'s deferred detail/wrinkle carrying left wave8 L7
   (detail_scale/wrinkle_strength never authored) and L8 (scalars
   unsanitised on the GPU path) as re-audits — wave8 L6 (forward
   fallback drops both maps) is now DONE in `a25cffd`, which carries
   detail/wrinkle maps, flags, scale and strength through the
   forward PBR path (`crates/render/src/shader.rs:232-238,387,402-407`
   and `prologue/src/render.rs:1807-1822` at HEAD by grep;
   subject/stat only, post-wave10, no QA review yet — the `b799475`
   missing-inputs pin and its wave10 D1 Low are superseded by that
   carrying and are not asserted closed beyond it); the SSAO parity
   residuals are wave10 B1 (Medium — the `182e6a9` surface-identity
   exclusion is unbounded and can vacate the strict interior/edge/max
   gates; assert an excluded-count bound and an interior-count floor,
   `src/bin/benchmark.rs:1047-1056,1663-1675,1895-1904` at wave10) and
   B2 (Medium — per-pixel triple-attachment readback in every parity
   loop, `:1670` at wave10; bulk normal readback or sampled check);
   thresholds themselves were not relaxed by `182e6a9` and the Blocked
   bullet stands RESOLVED unchanged): `qa-soft-deferred.md`
    beyond `9213033` — F2 per-fragment HashMap lookups, F7 per-vertex
    normalization drift, F8 non-finite pixels, F9 fog guard disagreement,
    F10 stale shadow maps, F11 deferred particle instancing unwired,
    F12 CPU skinned bind pose. `qa-taa.md` beyond `488be06`/`af2049b` —
    TAA-05 forward overlays bypass TAA/unjittered projection, TAA-07
    Halton/EMA bias, TAA-08 RGBA16F stall/ceiling, TAA-10 toggle dead on
    the forward path. `qa-render-final.md` leftovers F5 (fixed normal
    offset), F9/F10 (rasterizer equivalence claims), F11 (panic-safe
    restore), F12 (GL_CULL_FACE leak, partly restored by `72f1b65` — remainder item 4), F15 (dead API surface).
24. **Terrain-integration residuals** (world terrain border-normal residency landed in `41aefc3`; wave3-core F6 HashMap-order overlap Low is item 22; `GroundProbe` semantics pinned by tests in `fb1a2f1` (wave7-verified) and ground fields hardened in `ba56aa6` — but wave6 F6 (Low, this report's neighbour) found `GroundField::cell_covered` still does unchecked `ix + 1`/`iz + 1` at `prologue/src/level.rs:440-445` at wave6, `level.rs` untouched since) (`qa-terrain-integration.md` beyond
    `fd90c71`): F6 `raycast_level` distance units, F7 LOS fingerprint
    staleness (3-of-N heights), F8 half-cell marching misses thin features,
    F9–F14 lows (footprint clipping, spawn path, `GroundProbe` semantics — pinned by `fb1a2f1` tests, re-audit the report item against them,
    `rebuild_terrain` bounds/cost, NaN heights via pub fields).
25. **Input/rebinding residuals — RESYNCED** (pad merge/rumble/sensitivity sanitising and menu-edge re-arm on load landed in `8b31fe9` (wave7-verified in isolation), look input split across fixed steps in `7e61973`; sub-frame tap latching
    `596775a`, modifier-chord taps `a2d57a3` (wave2 F9) and one-shot tap
    release `36f5576` landed; wave4 verified the tap-release core sound
    and the wave3-core F1 chord false-positive is addressed by `36f5576`).
   Done above: rebinding conflict/INI merge (`a33282f`, `01d6d32`).
   Remaining: wave7 F4 (Low) — `merge_gamepad` sanitises sticks/triggers but not `look_dt` or pre-poisoned look fields (`prologue/src/input.rs:69-116` at wave7; `input.rs` untouched since `8b31fe9`) — and wave7 F5/F9 (Low, `7e61973` wording: "sum back to exactly" is bit-false for 3/5-step frames, and `--frames 0` still presents the splash card); wave4 IN-1 Low (modifiers ignore binding device scope,
   `crates/input/src/input_system.rs:523-542,666,678` at that review),
   and re-audit `qa-rebinding.md` F-01–F-15 and `qa-input.md` F7–F9
   against merged HEAD.
26. **World re-audit remainders (population / navigation / RPF IO / YCD
    errors)**: the headline unmapped items are DONE — NAV-F1 scratch
    generations, NaN endpoints and checked grid sizing (`90bc65a`,
    `crates/world/src/navigation.rs`) and RPF-IO-F1/F3/F8 bounded binary
    inflate, encrypted-entry rejection and TOC extent validation
    (`8cfc977`, `crates/asset/src/rpf.rs`), plus RPF resync/backslash
    edges (`eff3218`, wave2 F4/F12) and YCD count-mismatch reporting
    (`70e8920`); the NG plaintext edge is item 8 above. Still queued as
    re-audit items: population F11/F12/F16/F18 (`qa-population.md`, via
    `backlog-consolidated.md` unmapped clusters), navigation/RPF-IO lows
    in `qa-navigation.md`/`qa-rpf-io.md` (e.g. RPF-IO-F2 seek behaviour,
    wave3 L6 slow-path duplicate choice), and YCD error-precedence lows
    (wave2 F5, wave3 L7) checked against `90bc65a`/`8cfc977`/`eff3218`/
    `70e8920` before any are treated as open. No population/navigation/RPF/YCD file is touched in `8285ef5..HEAD` (world touches are `camera.rs` only, item 19); `659f09e`'s smart-streamer budget enforcement is now wave-9-verified (budget, teleport unload, prune and deterministic tie-break sound), with wave9 M6 (Medium) remaining — eviction ranking/LOD use 3D centre distance with centre Y = 115 m, inverting near/far priority at ground level (`crates/asset/src/smart_streamer.rs:186-199` at wave9; use XZ-plane distance) — plus wave9 L3 (Low, no incumbency/hysteresis so cutoff sectors thrash, `:204-224` at wave9). Re-audit the async/streamer lows against `659f09e` plus M6/L3.
27. **Lower queue**: `.ycd` remainder `qa-ycd.md` YCD-8–13 beyond
    `2f924d1`, rechecked against `daf1667`/`b87e440`/`70e8920` (RPF open
    allocation, pointer high-bits, public-API traps, name/duration
    edges; wave1 F1 public-API reachability is addressed by the
    `b87e440` error surface, with wave2 F5/wave3 L7 precedence lows in
    item 26); minimal 2-peer multiplayer in the Prologue (after net
    auth, items 2/12); docs/tooling residuals (`docs/render_frame.bmp`
    provenance, extraction-tool headers per `clean-room.md` RISK-3,
    wave5 L3/L4 asset-converter lows — malformed-geometry acceptance
    and predictable staging paths in
    `crates/asset/src/bin/convert_gta_xml.rs`, wave4 JS-1/JS-2 plugin
    Lows in `.opencode/plugins/ferge-routing/index.js:16-17,63-68,105-107,133`).
    Done since the old queue was written: GPU wrinkle/detail maps
    end-to-end (`26d1d6d`, `ca9445e`) — the former
    "only `u_surface_map`" claim is superseded — RAGE format notes
    reconciled with code (`9f6af84`), the design/QA reports are now
    tracked (`3d704ea`, `8cb390a`, `be75f9f` — see In flight), and the
    wave-9/wave-10 reviews are archived (`90d67a8`, `dd03c84`).
    Wave7/wave8 Lows in this queue: CLI `=` empty-path acceptance
    (wave7 F6, `prologue/src/main.rs:98-105` at wave7) and smoke
    range validation (wave7 F7, `prologue/src/smoke.rs:53-70` at
    wave7) — both files touched only by `a7fba75` in this range — plus
    wave8 L9/L11 (texture-upload failure path and recorder-test state
    modelling; see items 1/16/23) and the wave6/wave7 Low findings
    cross-pointed from items 2, 10, 19, 23, 24 and 25. The converter
    and plugin files are untouched in `8285ef5..HEAD`.

## Blocked or out of scope

- GPU parity SSAO residual - **RESOLVED in the parity harness** (`182e6a9`).
  At a coplanar corner the GPU and software paths can rasterize different
  faces because their depth values differ by a few ulps of the D24 buffer
  (probe: three fragments at 0.985459328 / 0.985459566 / 0.985459805).
  `parity_metrics` now excludes a pixel from both buckets only when the two
  G-buffers disagree on surface identity (`dot(normal) < 0.9`) and prints the
  excluded count (6 px in the SSAO corner). **No threshold was relaxed** (the
  0.02 MAE and 0.1 interior-max asserts are unchanged): `gpu_deferred_parity`
  passes (interior max 0.0693) and the full benchmark run completes. The
  TAA-resolved scene still reports interior max 0.1807 - not asserted, both
  normals agree, so it is a genuine TAA shading residual left visible. Cost:
  one GPU G-buffer readback per covered pixel, so the ignored parity test
  takes ~19 minutes in debug.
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
