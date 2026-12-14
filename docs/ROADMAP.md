# Ferge Roadmap

Living backlog for the engine, kept in sync with merged commits. "Done" means
implemented, tested and merged.

[Current work](#current-work-against-gta-v-rage) · [Outstanding constraints](#blocked-or-out-of-scope)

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
  (`69ac385`).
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

- Post-`dd03c84` re-audit to HEAD (`2d9faa4`..`c06b705`, 67 commits; verified
  item-by-item at HEAD, see `docs/reviews/next-reaudit.md`): PTFX anchored-curve
  mirror — scalar-run containment demotion replacing the start-order veto
  (`32b5da8`, Next item 3 pruned); glTF byteStride decoding (interleaved and
  padded matrix columns, `0a599f6`) and saturating texture rect/BMP-index math
  (`234318e`, item 5 pruned); weapon inventory residuals — held-trigger block
  across switches in every fire mode (`944c449`), persist owned pickups,
  ammo-pickup reload retention and aggregated shots (`3ed0362`), and
  saturated-pickup/hostile-respawn contract edges (`c06b705`, item 9 pruned);
  asset-pipeline ped/PTFX remainder verified at HEAD (usable-triangle
  predicate, orphan compaction, material-only decl slot, UV-rect and export
  finiteness — `73cec61`, `2177434`, item 15 pruned); vehicle-v2 QA2-V01–V10
  verified at HEAD (implicit wheel-spin solve, brake-to-stop pin, static-load
  corners, reverse drive, per-update sanitisation, handbrake/ABS split,
  bounded zero-drag speed, gear-ratio force, low-speed slip — `211a54a`,
  item 18 pruned; hashes for items 15/18 pre-date `dd03c84`, verified now).
- Remainder of the `dd03c84`..`c06b705` range (31 further commits, grouped;
  subjects as logged): platform/render — GL init serialized, per-thread
  capture/cursor ownership and XInput sanitisation (`55716eb`), `get_symbol`
  made `unsafe` with its contract (`53a5f37`), parent-directory flush,
  negative-seek rejection and saturating stopwatch (`bede7f7`), saturating
  pacer accumulator and exact step split (`e2d6e63`), mesh-upload
  sanitisation and GL binding restore (`b9d8815`), caller VAO capture/restore
  (`32ecdb2`), non-finite particle dt rejected and degenerate tangent bases
  orthonormalized (`5628d3b`); core/ECS/math/physics — exact GJK/EPA contacts
  and finite capsule math (`f5608c3`), ray/cloth input sanitisation and
  substep clamps (`b625d17`), certified matrix-inverse fallback and
  degenerate look-at/unit-quaternion edges (`f1598d4`), stable extreme-value
  lerp/clamp/transform order (`9567bf7`), canonical root ids and pinned
  event/scene invariants (`d5513d3`), accurate nested system counts
  (`cc4d09a`), frame-time sanitisation, unload isolation and exact resource
  accounting (`d4b6d2a`), canonical ECS stage order and Health liveness
  (`ea37756`); net — deterministic non-finite quantization (`3874082`),
  explicit Ephemeral trust, required key length and secret scrubbing
  (`80d51eb`), snapshot-cap corrections and delta-decoder pins (`78d3b2a`);
  prologue/gameplay/input — actor dt/angle/spawn sanitisation (`a582099`),
  showcase BMP/exit-code/weather validation (`5f9ef35`), audio/LOD driven
  from the resolved camera view (`3117ac8`), finite complete humanoid
  skeleton required (`ee0aa25`), GL resources dropped while the context
  lives and retarget allocation skipped on a miss (`cbae37d`), BOM stripped
  before `handling.dat` parsing (`f91bc3f`), deterministic rebind shapes
  and pinned allocator invariants (`d43bfe8`); docs — wave-11 archive
  (`bf6d1e8`), wave-12 archive (`cabb522`), wave-14/15 archives (`de8cccf`),
  dated perf/parity snapshot banners (`f30eafa`), README/COMPARISON figure and wording corrections
  (`6d676bd`).
- Post-`c06b705` wave to HEAD (`fbe6ccf`..`64ebff1`, 32 commits including
  the prior Next re-audit `fbe6ccf` and the wave-16 archive `b9fca31`,
  grouped): asset — NG archives classified by TOC plausibility (`e1e86b4`,
  Next item 8, already stubbed in `433dfff`), extra uri-less GLB buffers
  rejected, buffer-0 length normalized and BIN boundaries pinned
  (`9ccfa18`, item 1), RSC7 geometry deduplicated under a shared output
  budget with exact index width (`c707399`, item 14 named remainders),
  smart-streamer resident incumbency (`10a5146`, item 26 L3), vehicle
  bone-name reads bounded (`8c93f03`); render — complete GL frame-state
  capture/restore incl. element buffer, cascade setup inside the guard and
  panic-safe depth readback (`365bd3c`, item 4), read-only light params,
  float-space bone clamp and sanitized detail scalars (`a611c00`, item 23
  named fixes), cascade audit against the real generator chain with an
  independent program list (`52d78a4`, item 11 F3/F8), shadow-owner search
  truncated and spot cone cosines sanitized (`ce0ba3e`), exact TAA history
  ramp with documented resolve containment (`1bf1de2`); net — HELLO
  id/collision/capacity rejections reported (`c3889d9`, item 2 L6), HELLO
  rate limiting with observable baseline history and parser fuzz pins
  (`db85e2f`, wave-16-reviewed; its F1/F2 then fixed at HEAD), stateless
  HELLO cookie challenge and per-source rate buckets (`64ebff1`,
  post-wave-16, no QA review yet); platform/audio/input/camera/physics/
  animation — checked audio id allocation and paused-radio resume
  (`67a93d4`, item 20 named fixes), process-global cursor-clip ownership
  (`3532aaf`, item 22 M1 clip defect), exact look split, zero-frame
  presentation and device-scoped modifiers (`8cfc8cb`, item 25),
  orbit-escape recheck and released-rail fade (`60f8102`, item 19),
  terrain footprint/body-id/field hardening (`317b83d`), condvar drain,
  buffered BMP rows and cloth broadphase (`fe7a995`, wave-16-reviewed),
  animation public-surface exports with sorted-key preconditions
  (`fee8565`); VM/prologue — snapshot waits validated and the saturated
  counter accepted (`ab6c6fe`, item 6 W3), fractional wanted and headshot
  feedback to the HUD (`67e232a`, item 10 named fixes), shipped ped driven
  through `PedAnimator` with spine/neck required (`a182459`, item 17
  F14/F5), command text buffers reused across layouts (`ecb5b58`, item 10
  allocation claim), unified weapon-switch semantics (`0165e5e`, item 21
  L1), ambiguous ground-height overload removed (`377e6e3`), TAA-resolved
  overlay projection with honest forward-toggle refusal (`66bb2da`) and
  the persisted TAA preference kept across unrelated saves (`56fe813`,
  the wave-16 F3 fix), albedo sampler set explicitly in the textured path
  (`925a61a`); docs — Next re-audit at `c06b705` (`fbe6ccf`), NG-edge
  resolved marker (`433dfff`), wave-16 QA review archived (`b9fca31`).

## In flight at the 2026-12-13 sync

Tree state at this sync (verified with `git status --short` at HEAD
`64ebff1`, 2026-12-13, before this sync's own edits): **clean** — no
modified and no untracked files.

- **This sync's own edits** — `docs/ROADMAP.md` (modified) and
  `docs/reviews/roadmap-sync-5.md` (new) appear in `git status` after
  this sync runs; they are uncommitted until their owner commits them
  and are not claimed as merged.
- Everything the previous sync / re-audit listed as in flight has since
  landed: sync 4's own roadmap edits and report in `2d9faa4`, the
  Next re-audit at `c06b705` in `fbe6ccf`, the NG-edge stub in
  `433dfff`, and the wave-16 review in `b9fca31`. The post-`c06b705`
  HEAD advance (`e1e86b4` onward) is reconciled in this sync's Done
  range; only `56fe813`/`64ebff1` post-date the wave-16 review point
  and have no QA review yet.
- Everything the previous syncs listed as untracked is now tracked,
  including the wave-9 review (`90d67a8`) and the wave-10 review
  (`dd03c84`). A clean clone now carries them.

## Session baseline (2026-12-13)

- HEAD `64ebff1` (`feat(net): stateless HELLO cookie challenge and
  per-source rate buckets`); `git log --oneline 3da867a..HEAD` is the
  109-commit range: 10 to `dd03c84` (sync 4, `2d9faa4`), 67 to
  `c06b705` (re-audit `fbe6ccf`, report `docs/reviews/next-reaudit.md`)
  and 32 to HEAD (this sync). Previous roadmap sync `2d9faa4` (at
  `dd03c84`, report `docs/reviews/roadmap-sync-4.md`); the 1856-test
  baseline was recorded by `19d622c`. The tree was clean at this sync
  (see In flight above).
- Last measured full suite: **1856 passing, 0 failed, 8 ignored** at
  `556d0ed` (`cargo test --workspace --no-fail-fast`, 52 test binaries;
  includes the local gitignored `gta_extract` test) — this remains the
  last *measured full-suite* count, and no newer full-suite passing count
  is claimed at `64ebff1`. This sync ran no full suite, and `#[test]`
  attribute counts are not passing counts. The 1295 count at `69ac385`
  is superseded.
- Full suite currently passes; no newer passing count is claimed here.
  The two failing targets behind the earlier not-green note are both
  fixed: the skinned GLB rejection by `2209574`/`20fa163` (former Next
  item 1) and `prologue_scan` by `00d419b`. The green claim is the
  leader-reported result at this sync, not a count measured by this
  sync. Wave-16's targeted filters all passed (`b9fca31`); that is not a
  full-suite count. The Blocked SSAO bullet is RESOLVED
  (`182e6a9`/`670aaff`) and is unchanged by this sync.
- Model variants (2026-12-09 session note, environment state only): the
  session then used `opencode/muse-ember-1.1-free` /
  `opencode/subq-savant-1.4-free`. The routing plugin is now tracked
  (`.opencode/plugins/ferge-routing/`, `4e12fd2`), but no tracked
  OpenCode config in this repo verifies current model availability; do
  not treat this as a repo fact.

## Current work against GTA V (RAGE)

The [comparison](../COMPARISON.md) and [runtime observations](RAGE_BINARY_NOTES.md#runtime-observations)
identify the Windows reference build and the limits of the evidence.
The following local changes on 2026-12-14 supersede the corresponding
findings in the archived audit below. See the [FreePi handoff](FREEPI_HANDOFF.md) for the verification state.

| Audit item | Change | Remaining scope |
|---|---|---|
| 7 | The two wheel sizes share lazy meshes. Hidden attached wheels skip initialization. The odometer and phase reduction use `f64`. | Consumers assigning an `f32` to the public odometer must convert it. |
| 13 | VM snapshots now bind to the serialized program using a cached SHA-256 digest. Changed bytecode, strings and native declarations fail before restore. | Hosts constructing snapshots must supply the new fingerprint and keep native implementations compatible. |
| 14 | Vehicle skeleton candidates use an eight-byte, case-insensitive tag including NUL. Deterministic boundary tests replace a timing ratio. The display loader can substitute zero for non-finite UV components and logs the count. | Strict cache readers still reject every non-finite component. Other assembly findings need review. |
| 15 | The Blender exporter includes both chunk headers in the total GLB length. The export smoke test checks header length and chunk boundaries. | Regenerate old malformed exports before use. The Rust container reader remains strict. |
| 17 | The animation API documents the parent-order precondition and invalid-input panic. | State-machine and animator findings remain. |
| 22 | Native windows are thread-affine. Compile-fail tests cover both traits. Cloth collision reuses its expanded bounds. | Other platform and physics findings remain. |
| 23 | Deferred rendering returns the exact projection to overlays. BMP output reuses one row. TAA documentation explains clipping and rejection. | Author detail and wrinkle controls from assets. |
| 24 | Level rays already used world distances and terrain triangle traversal. Extreme finite input scales and near-unit cutoffs now have tests. | Review LOS invalidation and remaining integration cases. |
| 27 | Path flags reject empty values and missing values before short flags. Smoke validation checks durations and accuracy bounds. | Two-peer gameplay, converter and tooling work remain. |

The current network protocol is v3 with legacy v2 support. At `07c0f75`
the server constructors still default to `hello_cookie: false`. The cookie
challenge is enforced for v3 when configured. See item 12 for follow-up.
The separate [blocked items](#blocked-or-out-of-scope) still apply.

## Archived ranked audit at `64ebff1`

Re-audited 2026-12-13 against HEAD `64ebff1`
(`git log --oneline c06b705..HEAD`, 32 commits including the prior Next
re-audit `fbe6ccf`) and the full `3da867a..HEAD` range (109 commits; the
first 77 were reconciled by sync 4 and the `c06b705` re-audit), by reading
each item's cited file:line at HEAD and `git log --oneline -- <file>` for
its fixing commit (per-item evidence in `docs/reviews/roadmap-sync-5.md`).
Item numbering is retained 1–27 for cross-reference stability; severity
labels and counts describe that revision. Counts: **10
RESOLVED** (pruned below and in Done), **17 PARTIAL** (headline fixed,
named remainder verified still present or untraced at HEAD with refreshed
refs), **0 STILL OPEN**, **0 EXTERNAL/BLOCKED** in this list (the Blocked
section below is unchanged and externally blocked).
Pruned since the last sync: item 1 GLB residuals (`9ccfa18`), item 2 net
TOFU L6 (`c3889d9`), item 4 GL state restore (`365bd3c`), item 6 VM W3
(`ab6c6fe`) — each rechecked in HEAD code below. Already pruned: item 8 NG
plaintext edge (`e1e86b4`), item 3 PTFX mirror (`32b5da8`), item 5
byteStride + texture rect (`0a599f6`, `234318e`), item 9 inventory I1/I2
(`944c449`, `3ed0362`, `c06b705`), item 15 asset-pipeline ped/PTFX
remainder (`73cec61`, `2177434`), item 18 vehicle-v2 QA2-V01–V10
(`211a54a`). The wave-16 QA report (`b9fca31`) was used as a pointer only;
`56fe813`/`64ebff1` post-date it and have no QA review yet, so their
fixes rest on HEAD code reads. Only the named remainders below are still
queued — do not treat the original severities of pruned headlines as
untouched.

1. **PRUNED — RESOLVED** (GLB loader residuals, wave8 L1–L5 + wave-15 F4):
   extra uri-less buffers rejected at load, buffer-0 length normalized to
   the payload, BIN tail/boundary pinned (`9ccfa18`); see Done.
2. **PRUNED — RESOLVED** (net TOFU residual): case-fold (`57530ce`/
   `bade86b`), production Ed25519 (`8bc7efd`) and wave5 L6 reportable HELLO
   drops (`c3889d9` — id-0, collision and capacity now emit
   `(0, Failed(...))` in report mode); see Done.
3. **PRUNED — RESOLVED** (PTFX anchored-curve mirror): scalar-run
   containment demotion in `32b5da8`; see Done and item 15 evidence in
   `docs/reviews/next-reaudit.md`.
4. **PRUNED — RESOLVED** (GL state restore, wave6 F3 + wave-14 F1 + L8):
   complete frame-state capture/restore incl. the element buffer, cascade
   setup inside the guard, panic-safe depth readback and checked point-face
   reads (`365bd3c`); see Done.
5. **PRUNED — RESOLVED** (glTF byteStride blindness + texture rect
   overflow): `0a599f6` (strided validation `loader.rs:541-581`, decoder
   `:710`) and `234318e` (`texture.rs:140-157,203-221,295`); see Done.
6. **PRUNED — RESOLVED** (Script-VM wait residuals, wave4 VM-W1/W2/W3):
   W1/W2 in `63f11c9`; W3 snapshot-wait validation and saturated-counter
   acceptance in `ab6c6fe`; see Done.
7. **Prologue vehicle residuals (Medium wave4 VEH-1/VEH-2; Lows) —
   PARTIAL**: VEH-1 fixed by `98ea09e`, VEH-2 and three lows by `d7bc175`
   (see the `c06b705` re-audit). Remaining Low, unchanged in
   `c06b705..HEAD` (`vehicles.rs` untouched in the range; refs refreshed):
   `append_wheels` still builds `wheel_mesh` on every call
   (`prologue/src/vehicles.rs:956,968` — no cache field exists) and builds
   it even when every wheel is then skipped; the odometer is still a
   public `f32` (`:371`).
8. **PRUNED — RESOLVED** (NG archive plaintext edge, Medium wave5 F2):
   `e1e86b4` classifies by TOC plausibility (`validate_plaintext_toc`) instead
   of the header word alone: a plausible plaintext TOC still parses, while a
   ciphertext or empty TOC returns `UnsupportedEncryption`; per-entry
   rejection stays pinned. `crates/asset/src/rpf.rs` has 30 rpf tests green
   plus the `prologue_scan` integration test. See Done.
9. **PRUNED — RESOLVED** (weapon inventory I1/I2): held-trigger block in
   every fire mode (`944c449`, `prologue/src/weapons.rs:626-648,577-593`),
   saturated-pickup non-consumption (`c06b705`, `:1163-1169`); see Done.
10. **HUD extras residual (High HUD-F01/F-06 residual) — PARTIAL**: blips
    headline done (`4f9eaed`), projection hardened (`ddbb701`), and the
    four named residuals fixed in this range — fractional wanted and
    headshot markers (`67e232a`; `wanted_display()` feed
    `prologue/src/app.rs:1431`, `hits.hit(feedback.headshot())` `:1437`),
    `push_blip` now validates anchor, source and difference (`app.rs:1346-1356`),
    and retained command text buffers are reused across layouts with the
    allocation claim restated (`ecb5b58`; `prologue/src/ui.rs:898`,
    `prologue/src/hud.rs:3-7`). Remaining: re-audit `qa-hud.md`
    F-06/F-09–F-19 and wave2 F8 (pause ageing) against
    `aee0af8`/`8cc115c`/`ddbb701`/`67e232a` — untraced in this sync.
11. **CSM residuals — PARTIAL**: headline CSM-1–CSM-4 done pre-sync;
    CSM-7 fixed by `1500435`; wave7 F3/F8 fixed by `52d78a4` — the audit
    now mirrors every generator replacement read from its own source
    (`crates/render/src/shader.rs:2376-2398`, CSM-6) and pins an
    independent hard-coded program/stage list (`:2313-2373`). Remaining:
    re-audit CSM-5 bias margin and CSM-8–17 against
    `1500435`/`ef6c6ca` — untraced in this sync.
12. **Network round-3 / security-net residuals beyond item 2 — PARTIAL**:
    landed since the last sync: Ed25519 (`8bc7efd`), secret forgetting
    (`055b8e3`), typed transcript gating (`e36563d`), and in this range
    HELLO rate limiting with observable baseline history and parser fuzz
    pins (`db85e2f`, wave-16-reviewed) plus the stateless HELLO cookie
    challenge and per-source buckets (`64ebff1`; per-source admission
    `handle_from` `crates/net/src/session.rs:1503`, non-finite `now`
    ignored `:1411-1419`, cookie opt-in `:1393-1404`). Remaining: the
    cookie is still off by default (`:1398-1400`) and the legacy `handle`
    path still shares the default-source bucket (`:1498`); wave9 L5 (Low)
    — jumps of `>= 2^31` ticks are still ignored but now observable and
    resyncable (`crates/net/src/snapshot.rs:305-313`, test `:919`), and
    `latest`/`oldest_tick` still expose raw ticks (documented); no
    production `BaselineHistory` caller exists in-tree (export
    `crates/net/src/lib.rs:38` and tests only); `qa-net3.md` F2–F9, the
    sequence-latch extraction path, security-net lows and fuzz targets
    (in-tree LCG pins only, no `fuzz/` tree) remain untraced.
13. **Script-VM v2 lows / spec decisions — PARTIAL (HEADLINE DONE)**:
    VM2-01–VM2-05 closed by `9f982ad`, W1/W2 by `63f11c9` and W3 by
    `ab6c6fe` (items 6). Remaining lows VM2-06/09–14 are documented spec
    decisions whose semantics neither `63f11c9` nor `ab6c6fe` (the only
    `script.rs` touches in `dd03c84..HEAD`) changed: no program
    fingerprint (VM2-12, `crates/gameplay/src/script.rs:1266`),
    `WaitUntil` on an unknown key waits indefinitely by design (VM2-10,
    `:29-31`). Decide or amend each; do not treat VM2-01–VM2-05/W3 as
    open.
14. **RAGE reader + GTA assembly residuals — PARTIAL**: VFS/JSON/rage
   sub-items landed pre-sync (`234318e`, `07395b1`, `a00e631`); wave9
   M7/L4 fixed by `c707399` — duplicate geometry deduplicated by resolved
   offset under one shared output budget across tiers
   (`crates/asset/src/rsc7.rs:707-713,885-907`, test `:2202`) and exact
   index width (`:547-563`). Remaining: re-audit
   `qa-rage-reader2.md` F4–F14 and `qa-gta-assembly.md` remainder
   (untraced), plus wave-16 F8 (Low) — the vehicle bone-scan linearity
   pin is a fragile wall-clock ratio test (`8c93f03` bounded the reads;
   the pin itself is the residual).
15. **PRUNED — RESOLVED** (asset pipeline QA remainder): ped findings
    #5–#10 and ptfx #3/#4 verified fixed at HEAD (`73cec61`, `2177434`;
    mirror defect item 3 in `32b5da8`); see Done.
16. **Prologue water residuals — PARTIAL**: wave8 L10 fixed by `ed634db`
    and f64 wave extents by `321595b`. Remaining: re-audit
    `qa-prologue-water.md` F3–F5, F7–F14 and `qa-prologue-water2.md`
    R3–R7 against `0ddbd84`/`605ad3f`/`321595b`/`ed634db` — not traced
    line-by-line in this sync (the prologue water surface logic itself
    is untouched in `c06b705..HEAD`; the range's `render.rs` touches are
    overlay-projection/sampler only).
17. **Animation state machine + ped animator — PARTIAL**: persisted
    per-layer machines (`f3f1bf2`) and retarget ranking (`9a72912`) landed
    pre-sync; ped-animator F14 and wave-14 F5 fixed by `a182459` — the
    shipped ped is driven through a production `PedAnimator` caller
    (`prologue/src/actors.rs:100,334-359`) and the required-joints gate
    now includes the spine/neck chain (`prologue/src/gta_rig.rs:24-26`,
    test `:315`). Remaining: the mediums/lows of
    `qa-state-machine.md`/`qa-ped-animator.md`/`qa-animation.md` remain
    untraced, plus wave-16 F6 (Low) — the `local_to_model_into` doc
    overpromises totality for an invalid skeleton (`fee8565`).
18. **PRUNED — RESOLVED** (vehicle v2 QA2-V01–V10): implicit wheel-spin
    solve, brake-to-stop pin and per-item regression sections verified
    at HEAD in `211a54a`; see Done.
19. **Prologue camera residuals — PARTIAL**: render-camera L1/L2
    (`49e1e09`), `TimeOfDay::total_seconds` (`dd78952`) and production
    mission rails (`b92e1ac`) landed pre-sync; wave6 F5 and wave-14 F6
    fixed by `60f8102` — the adjusted orbit escape point is rechecked
    (`crates/world/src/camera.rs:234-241`, tests `:516,546`) and a released
    rail fades out (`release_rail`, `prologue/src/camera.rs:644`, test
    `:1655`). Remaining: `qa-camera.md` C09–C18 lows untraced.
20. **Master-bus + audio residuals — PARTIAL**: pan/clamps, WAV/reverb
    and listener bounds landed pre-sync (`5b39f22`, `c69ac04`,
    `fe50e70`); wave3-core F9 and wave5 L-09 fixed by `67a93d4` — checked
    id allocation (`crates/audio/src/audio_system.rs:153`, callers
    `:208,396,873`) and paused-radio resume instead of stacking
    (`prologue/src/audio.rs:987-997`, test `:1373`). Remaining: re-audit
    `qa-master-bus.md` F5–F10 and `qa-audio-v2.md` lows — untraced.
21. **Mission/weapons residuals — PARTIAL**: wave-11 M1–M3 (`3ed0362`)
    and contract edges (`c06b705`) landed pre-sync; wave-11 L1 fixed by
    `0165e5e` — Q-cycle now uses the cancelling switch like 1/2/3 with the
    result surfaced (`prologue/src/mission.rs:1810-1825`). Remaining:
    re-audit `qa-mission-weapons.md` F1/F3–F13, `qa-weapons.md` W06–W11
    and `qa-prologue-v2.md` F1–F6 against HEAD — untraced.
22. **Foundations/math-platform/world-physics residuals — PARTIAL**:
    wave9 H1/M2/L6 and wave3 F3 landed pre-sync (see the `c06b705`
    re-audit); the wave9 M1 clip defect is fixed by `3532aaf` —
    process-global clip ownership, release only by the current owner
    (`crates/platform/src/window.rs:365-403,1167-1215`, tests `:4238,4258`).
    Remaining narrow M1 remainder: `NativeWindow` is still
    `unsafe impl Send + Sync` (`:437-438`), now over the global clip
    owner. The rest (`qa-math-platform2.md` F3–F15,
    `qa-world-physics-v2.md` V2-03+, `qa-foundations.md` L1–L9,
    performance also-rans) is untraced, plus wave-16 F9 (Low) — the cloth
    broadphase allocates its expanded-collider list on every `collide()`
    call (`fe7a995`).
23. **Render residuals beyond the CSM/TAA/post waves — PARTIAL**:
    wave6 F2/S1 (`686ed19`), wave10 B1/B2 (`c543f6b`) and wave15 F1
    (`fb4a23d`) landed pre-sync; wave9 M3/M4/M5 fixed by `a611c00` —
    light params are read-only through `Deref` (params private,
    `crates/render/src/light.rs:50-95`, compile-fail pin `:58-62`), GLSL
    bones clamp in float space before the `int` conversion
    (`crates/render/src/pbr_pipeline.rs:63`, test `:510`), `non_negative`
    caps `+inf` (`pbr_pipeline.rs:189`, test `:528`; host twin
    `light.rs:28-31`) — and detail scalars are sanitized on consume
    (`crates/render/src/gpu_deferred.rs:943-961,2562`). Remaining: L7 —
    `detail_scale`/`wrinkle_strength` are still not authored from assets
    (defaults `gpu_deferred.rs:926-927`; no asset authoring traced in
    this range); wave-16 Lows F4 (overlay projection recovered by
    inversion, fragile staleness), F5 (BMP export materializes the whole
    image) and F7 (TAA ramp "exact mean" doc caveat); the
    `qa-soft-deferred.md`/`qa-taa.md`/`qa-render-final.md` leftovers
    remain untraced.
24. **Terrain-integration residuals — PARTIAL**: wave6 F6 fixed by
    `1532317` pre-sync. Remaining: `qa-terrain-integration.md` F6
    `raycast_level` distance units, F7 LOS fingerprint staleness, F8
    half-cell marching, F9–F14 lows — untraced (`317b83d` terrain
    footprint/field hardening and `377e6e3` ground-height overload
    removal touched the area in this range, subject/stat only, not
    traced finding-by-finding).
25. **Input/rebinding residuals — PARTIAL**: wave7 F4 fixed by `5644046`
    pre-sync; wave7 F5 and wave4 IN-1 fixed by `8cfc8cb` — cumulative
    look shares sum back exactly (`prologue/src/app.rs:1629-1632`, test
    `:2192`), the zero-frame budget is checked before any presentation
    (`app.rs:438`, tests `:2150,2162`), and modifier holding is
    device-scoped (`crates/input/src/input_system.rs:536,547`). Remaining:
    re-audit `qa-rebinding.md`/`qa-input.md` — untraced.
26. **World re-audit remainders (population/navigation/RPF IO/YCD) —
    PARTIAL**: wave9 M6 (`2fe28f6`) and population spawn clearance
    (`dd78952`) landed pre-sync; wave9 L3 fixed by `10a5146` — resident
    incumbency bonus so cutoff sectors stop thrashing
    (`crates/asset/src/smart_streamer.rs:25-30,258`, test `:456`).
    Remaining: population F11/F12/F16/F18 and the navigation/RPF-IO/YCD
    lows remain untraced (`navigation.rs`/`ycd.rs` untouched in
    `c06b705..HEAD`; `rpf.rs` touched only for the item-8 NG edge).
27. **Lower queue — PARTIAL**: wave8 L9 fixed by `ed634db` pre-sync.
    Remaining at HEAD, unchanged in `c06b705..HEAD` (per-file log:
    `main.rs`/`smoke.rs`/`ycd.rs`/`convert_gta_xml.rs`/plugin JS all
    untouched in the range): wave7 F6 (Low) — CLI `=` path forms still
    take the value verbatim, empty included (`prologue/src/main.rs:98-105`),
    and `next_value` still accepts single-dash values (`:121-130`);
    wave7 F7 (Low) — smoke validation still checks finiteness only, no
    value ranges (`prologue/src/smoke.rs:62-70`); `.ycd` YCD-8–13
    remainder, converter lows, plugin JS lows,
    `docs/render_frame.bmp` provenance, and minimal 2-peer multiplayer
    (no multiplayer/peer code under `prologue/src` at HEAD).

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
