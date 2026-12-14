# Ferge Roadmap

Living backlog for the engine, kept in sync with merged commits. "Done" means
implemented, tested and merged.

[Current work](#current-work-against-gta-v-rage) · [Outstanding constraints](#blocked-or-out-of-scope)

## Done (highlights)

- Wave 17 audit sweep — every item of the backlog below was traced against
  `888917f` and recorded as fixed-with-a-pin, already-fixed-at-HEAD (commit +
  pinning test), by-design-with-a-contract, or honestly untraced
  (`docs/reviews/wave-17-merges.md`). Real fixes landed in RPF version
  synthesis, terrain LOD height, glTF material extras, the canonical shadow
  normal offset, PPM export, non-finite physics restitution, HELLO-cookie
  enforcement and HUD pause ageing; the wave also added the two-peer netplay
  driver (`prologue/src/netplay.rs`).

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
7. **Prologue vehicle residuals (Medium wave4 VEH-1/VEH-2; Lows) — RESOLVED
   (wave 17)**: VEH-1 fixed by `98ea09e`, VEH-2 and three lows by `d7bc175`.
   The last two lows are fixed at HEAD (by `888917f`): `wheel_setup` returns a
   per-silhouette-bucket `&'static OnceLock<MeshBuf>` and `append_wheels` takes
   it through `get_or_init` *after* the hidden-wheel `continue`, so a wheel mesh
   is built once per bucket per process and never at all when every wheel is
   skipped (`prologue/src/vehicles.rs:892-899,980-1000`, pin
   `wheel_mesh_is_shared_by_size_and_hidden_wheels_emit_nothing`), and the
   odometer is an `f64` (`:371`) with `wheel_spin` wrapping via
   `rem_euclid(TAU)` (`:903-914`, pin
   `wheel_spin_keeps_small_steps_after_long_drives`). Wave 17 added the missing
   invalidation guarantee: the cache is keyed by bucket, so the bucket's radius
   must be part of the key — `wheel_setup` now documents that pairing and
   `the_shared_wheel_cache_matches_its_own_bucket` asserts each bucket's cached
   tread radius matches its own `radius + 0.02`.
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
11. **CSM residuals — RESOLVED except the parity/perf half**: headline
    CSM-1–CSM-4 done pre-sync; CSM-7 fixed by `1500435`; wave7 F3/F8 fixed by
    `52d78a4` — the audit mirrors every generator replacement read from its own
    source (`crates/render/src/shader.rs:2066-2096`, CSM-6) and pins an
    independent hard-coded program/stage list (`:2320-2376`). Wave 17 re-traced
    CSM-5/CSM-8–17 at HEAD:
    - CSM-1 per-pixel depth clip for ortho cascades
      (`crates/render/src/deferred.rs:2747-2750`, ortho call at `:1335-1336` —
      the earlier cite had drifted).
    - CSM-2 `scene_bounds` growth (`shadow_map.rs:588-645`), CSM-3
      (`pass.rs:255-266,292-305`), CSM-6 (audit above), CSM-7
      (`shadow_map.rs:194-210,328,556`), CSM-8 per camera type (`pass.rs:223-241`,
      `deferred.rs:751-765`, `shadow_map.rs:405-438,541-549`), CSM-10 and CSM-15
      (`shadow_map.rs:180-190,445-499,603-623,720-733`; tests
      `:1318-1352,1459-1550,1595-1629`), CSM-12/13/14/17 in the GPU path
      (`gpu_deferred.rs:1173-1181,2492-2515,3093-3107,6165-6197`), CSM-9 accepted
      and documented (hard cascade selection, `shadow_map.rs:26-42`).
    - **CSM-11 (absurd aspect/lens → NaN)** is fixed by the `MIN_ASPECT`/
      `MAX_ASPECT` clamp (`shadow_map.rs:453-454`, from `a797657`) plus
      `bounded_extent` and new `debug_assert!`s on view-projection/radius/texel
      finiteness in `fit_cascades_with`. Correction to the previous note: the
      tests at `:1318-1352,1459-1550` predate this wave and `a797657` — not
      `1500435`/`ef6c6ca`/`4ae81cc`/`888aab1`/`556d0ed` — is the commit that
      introduced the clamp.
    - **CSM-5 (per-cascade bias/offset) now has ONE formula for both paths**:
      `shadow_normal_offset` + `gpu_deferred::cascade_shadow_bias`, surfaced as
      `cascade_shadow_parameters` (`deferred.rs:768-847`), and the GPU uploads the
      same pair (`gpu_deferred.rs:2794-2799`, depth range proven equal by
      `gpu_deferred.rs:5143`). The old software `cascade_bias_scale` (texel ratio,
      cap 16) and its `MAX_CASCADE_BIAS_SCALE` no longer exist, which removes the
      contradiction the previous note carried.
    - **Accepted trade-off, no numeric cap (decision).** The normal offset is
      `max(0.02, 2·texel_world)`: it grows with the cascade's own texel footprint
      and has no separate upper clamp. For the shipped 4-cascade 1024²
      configuration the measured per-cascade offsets are 0.09752 / 0.19137 /
      0.40325 / 1.39360 world units — the far cascade trades ~1.4 units of
      peter-panning for a receiver that cannot self-shadow at that texel size.
      Instead of a cap, the value is pinned exactly per cascade
      (`cascades_improve_shadow_quality_on_a_long_range_scene`: interior
      `0.0 ± 1e-6`, top row `1/3 ± 1e-6`, measured texels in the comment) and the
      GPU↔software parity MAE on the base scene is unchanged at 0.0001, so both
      paths agree. The old `< 0.1` top-row assertion measured self-shadowing from
      an offset too small for the texel, so it was re-baselined rather than
      loosened — `cascaded < single * 0.5` still holds.
    - Also pinned this wave: a 96-case enclosure sweep
      (`random_fits_keep_every_slice_corner_inside_its_ortho_volume`) with a
      sensitivity proof against `extent / (1 - 1/map_size)`.
    Remaining: CSM-4's parity half — `src/bin/benchmark.rs` still fits one cascade
    (`ShadowPass::new(1024, 1)` at `:671,924,1246,2234`), so no CPU↔GPU cascade
    parity scene exists; CSM-15's sampler tail (`deferred.rs:706-720` still
    trusts `Cascade::index`); CSM-16 perf (serial per-cascade software raster
    `deferred.rs:1249-1267`, no per-cascade bounds culling on the GPU). Also
    unreviewed since the CSM-2 fix: the `scene_bounds` growth widens the lateral
    light-space box for casters whose ortho projection cannot reach the slice,
    trading cascade resolution for margin.
12. **Network round-3 / security-net residuals beyond item 2 — RESOLVED
    (wave 17, one behaviour change)**: Ed25519 (`8bc7efd`), secret forgetting
    (`055b8e3`), typed transcript gating (`e36563d`), HELLO rate limiting with
    observable baseline history and parser fuzz pins (`db85e2f`) and the
    stateless HELLO cookie challenge with per-source buckets (`64ebff1`) landed
    earlier. Wave 17 closed the remainder:
    - **Cookie default (behaviour change).** The cookie was opt-in, so an
      unconfigured server answered a v3 HELLO with a WELCOME and spent one
      ephemeral X25519 key pair per token-bucket-admitted HELLO from a
      spoofable source. `Session::new` now sets
      `hello_cookie: role == SessionRole::Server` and
      `SessionTable::with_capacity` sets `true`, with explicit off-switches
      `Session::without_hello_cookie`/`SessionTable::without_hello_cookie`;
      v2 (`LEGACY_PROTOCOL_VERSION`) is never challenged, so legacy peers are
      unaffected. Pinned by `hello_cookie_challenge_is_the_shipped_default`,
      `legacy_v2_peers_keep_working_under_the_cookie_default` and
      `without_hello_cookie_answers_v3_directly`
      (`crates/net/src/session.rs`), and mutation-checked: reverting the two
      defaults fails the first test.
    - **Legacy `handle` admission — by design, now documented.** `handle` takes
      no source, so per-source admission is impossible by construction and
      every peer spends `DEFAULT_HELLO_SOURCE`'s bucket; `handle_from` is the
      only per-source key. Documented at `handle` (`session.rs:1548-1560`) and
      pinned by `the_source_less_handle_shares_one_hello_bucket`. Giving
      `handle` a source would just be `handle_from`.
    - **wave9 L5 (Low) — closable as shipped.** `tick_is_newer` is public,
      `record` reports `RecordOutcome::Ignored`, the ambiguity is documented
      and `clear()` is the resync path
      (`crates/net/src/snapshot.rs:301-342`,
      `baseline_history_reports_an_ambiguous_jump_and_can_resync`). Not
      splitting `Ignored` into stale-vs-jump: serial arithmetic cannot tell
      them apart and the caller owns the tick source.
    - **`BaselineHistory` has no wiring target — API-side statement instead.**
      It appears only as an export (`lib.rs:38`) and in its own module; the
      session layer is payload-opaque and keeps no acked-tick state, and
      `plan_packets` is likewise test-only. Rather than invent a server loop,
      the intended wiring (record → `latest()` → `get(acked_tick)` baseline →
      `plan_packets`) is a compiled doctest on the type (`snapshot.rs:315-342`).
    - **`qa-net3.md` F2–F9 — all fixed at HEAD** by `52873b8`: retransmit
      give-up latches `failed` + `PeerUnresponsive` and drops the hole, `queue`
      rejects `EmptyPayload`, `ReliableChannelConfig` bounds are clamped
      (including `rto_min > rto_max`), receive errors are surfaced by
      `UdpLink::take_error`, the loopback error log is bounded by
      `MAX_LOOPBACK_ERRORS`, `Session::close` works from any state, PONG never
      seals past the reserved rekey watermark and a rekey that cannot seal
      latches `Closed`, and the UDP receive buffer is sized
      `HEADER_BYTES + min(max_payload, MAX_UDP_PAYLOAD)`.
    Remaining: security-net lows and real fuzz targets — in-tree LCG pins only,
    there is no `fuzz/` tree. Unstarted, not traced.
13. **Script-VM v2 lows / spec decisions — RESOLVED (decisions recorded)**:
    VM2-01–VM2-05 closed by `9f982ad`, W1/W2 by `63f11c9` and W3 by `ab6c6fe`
    (item 6). The remaining lows were re-traced at HEAD and each is a documented
    spec decision that the only later `script.rs` commits did not change: no
    program fingerprint (VM2-12), and `WaitUntil` on a key that is never set
    waits indefinitely by design (VM2-10, decision recorded at
    `crates/gameplay/src/script.rs:1524-1535`). The one spec decision that was
    only described — how much a `WaitUntil` that is *already* true costs — is now
    pinned: `wait_until_on_an_already_true_global_costs_exactly_one_tick`
    (`crates/gameplay/src/script.rs:3397`). Nothing here is open, and
    VM2-01–VM2-05/W3 are not open either.
14. **RAGE reader + GTA assembly residuals — RESOLVED (wave 17)**: VFS/JSON/rage
    sub-items landed pre-sync (`234318e`, `07395b1`, `a00e631`); wave9 M7/L4
    fixed by `c707399` — duplicate geometry deduplicated by resolved offset under
    one shared output budget across tiers and exact index width
    (`crates/asset/src/rsc7.rs:547-563,707-713,885-907`, test `:2202`). Wave 17
    re-traced `qa-rage-reader2.md` F4–F14 and the `qa-gta-assembly.md` remainder
    at HEAD: each is fixed or by-design in `crates/asset` (`gta.rs`, `rsc7.rs`,
    `rpf.rs`, `model.rs`), and the wave-16 F8 residual — a fragile wall-clock
    ratio pin over the vehicle bone scan — was replaced by a deterministic one:
    the tag slice is bounded by `CHASSIS_TAG_LEN` and read through
    `record_tag_bytes`, so the pin asserts the bytes read, not elapsed time
    (`crates/asset/src/gta.rs`). Wave 17 also closed a real reader defect in the
    same area: `resource_version_from_name` synthesised a version from trailing
    digits in any final segment, so `something.v1` was mis-read as resource
    version 1; it now requires a genuine extension in the final segment
    (`crates/asset/src/rpf.rs:196-216`, pin
    `test_version_synthesis_requires_a_real_extension`). Remaining: the
    converter and `.ycd` lows, tracked under item 27.
15. **PRUNED — RESOLVED** (asset pipeline QA remainder): ped findings
    #5–#10 and ptfx #3/#4 verified fixed at HEAD (`73cec61`, `2177434`;
    mirror defect item 3 in `32b5da8`); see Done.
16. **Prologue water residuals — RESOLVED (wave 17)**: wave8 L10 fixed by
    `ed634db` and f64 wave extents by `321595b`. Wave 17 re-traced
    `qa-prologue-water.md` F3–F14 and `qa-prologue-water2.md` R1–R7 at HEAD and
    every one is fixed or by-design in `prologue/src/render.rs`: one
    `basin_inset` drives tint and foam through `smoothstep(0, WATER_EDGE_FADE, …)`
    (`:152,183,324,531`; pin `foam_colour_is_continuous_across_the_waterline`
    `:2305`), `reset_program_material` (`:789`) restores the full neutral
    material per program, `upload_scene_uniforms` (`:1333`) plus `OVERLAY_ORDER`
    (`:748`) draw emissive after water, `march_shore` with
    `MARCH_STEP`/`MARCH_REFINE` (`:329-358`) removes the inset steps, the splat
    foam is a triangle walk (`:385`, pin `:2613`), `elapsed` is `f64` with
    `WATER_TIME_WRAP` (`:676-688`) so the phase stays exact after long runs, and
    a const assert keeps the crest under `WATER_LEVEL`. Three residuals left the
    water-surface layer rather than being open: F8 (per-frame `Vec<GpuObject>`)
    needs an owned-batch submission API in `ow-render`, and F9/F11/F14 are
    vehicle/actor state in `vehicles.rs`/`mission.rs`, tracked under items 7, 21.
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
19. **Prologue camera residuals — RESOLVED (wave 17)**: render-camera L1/L2
    (`49e1e09`), `TimeOfDay::total_seconds` (`dd78952`) and production mission
    rails (`b92e1ac`) landed pre-sync; wave6 F5 and wave-14 F6 fixed by
    `60f8102`. Wave 17 traced all ten `qa-camera.md` C09–C18 lows at HEAD, and
    each is fixed or accepted-and-documented: the rig pose stays clean for
    gameplay logic while consumers use `view()` and
    `build_dynamic_geometry(view.pos)` (`prologue/src/camera.rs:1041-1049`), the
    aim FOV is derived from the base FOV (`:843-845`, tests `:1478,1537`), a rail
    shorter than the blend still arrives because the step is proportional to the
    remaining angle (`:268`), clocks wrap with `rem_euclid` and the shake noise is
    periodic over the wrap (`:57,1020-1028`, test `:1445`), the look-at antipode
    takes an explicit perpendicular axis (`:273`, test `:1989`), the compounded
    rail easing is documented (`:380-381`), a rail path-name mismatch ends
    playback (`:697`, test `:1812`), FOV limits clamp to `1..179` (`:177-180`)
    and the determinism claim now names the trauma events (`:66`). C18 (the
    shaken eye can sit slightly inside geometry near a wall) is accepted as the
    QA recommended and stated in `view()` (`:1047-1049`).
20. **Master-bus + audio residuals — RESOLVED (wave 17)**: pan/clamps, WAV/reverb
    and listener bounds landed pre-sync (`5b39f22`, `c69ac04`, `fe50e70`);
    wave3-core F9 and wave5 L-09 fixed by `67a93d4` — checked id allocation
    (`crates/audio/src/audio_system.rs:153`, callers `:208,396,873`) and
    paused-radio resume instead of stacking (`prologue/src/audio.rs:987-997`,
    test `:1373`). Wave 17 traced the `qa-master-bus.md` F5–F10 and
    `qa-audio-v2.md` lows at HEAD: each is fixed or by-design, and the one
    undocumented contract — `set_sound_pitch` accepts `0.01..=8.0` and clamps
    outside it — is now stated on the method
    (`crates/audio/src/audio_system.rs`).
21. **Mission/weapons residuals — PARTIAL**: wave-11 M1–M3 (`3ed0362`) and
    contract edges (`c06b705`) landed pre-sync; wave-11 L1 fixed by `0165e5e` —
    Q-cycle now uses the cancelling switch like 1/2/3 with the result surfaced
    (`prologue/src/mission.rs:1810-1825`). Wave 17 fixed the `qa-weapons.md` W07
    documentation defect — `capsule_normal` no longer claims a unit normal it
    does not return (`prologue/src/weapons.rs`) — and confirmed that the
    destroyed-car state residual (steer/odometer/health across a wreck) belongs
    to `vehicles.rs`/`mission.rs` here, not to the water layer. Remaining:
    re-audit `qa-mission-weapons.md` F1/F3–F13, `qa-weapons.md` W06–W11 and
    `qa-prologue-v2.md` F1–F6 against HEAD — untraced.
22. **Foundations/math-platform/world-physics residuals — RESOLVED (wave 17)**:
    wave9 H1/M2/L6 and wave3 F3 landed pre-sync; the wave9 M1 clip defect is
    fixed by `3532aaf` — process-global clip ownership, release only by the
    current owner (`crates/platform/src/window.rs`, tests `:4238,4258`). Wave 17
    closed the remainder:
    - The narrow M1 tail is gone: there is no
      `unsafe impl Send/Sync for NativeWindow` any more (removed by `888917f`),
      and the two `compile_fail,E0277` doctests that guard it
      (`crates/platform/src/window.rs:405-431`) are proven live — re-adding
      either impl fails both.
    - `qa-math-platform2.md` F3–F15: F3 inverse equilibration with f64
      certification (`crates/math/src/mat.rs:186-262`, tests `:808,840`), F6/F7
      unit-ness after `debug_assert`s (`vec.rs:181-206`, test `:569`), F14
      scale-safe normalise/length (`vec.rs:96-123`, `quat.rs:92-123`, test
      `:609`), F8/F9 repeatable panic payload and cross-pool helping
      (`crates/platform/src/thread.rs:96-170`, tests `:874,895,915,926`),
      F10/F15 filesystem, F11/F12 settings, F13 time.
    - `qa-foundations.md` L1–L9: pool, allocator, stack allocator, ECS world and
      entity handles, core resource/scene/event (`crates/memory`, `crates/ecs`,
      `crates/core`).
    - L7's accounting pin was **toothless** and is replaced:
      `a_registration_is_never_visible_before_it_is_accounted`
      (`crates/core/src/resource.rs:509-565`) fails 3/3 with split locks while the
      shipped stress test still passes — that is how the gap was proven.
    - `qa-world-physics-v2.md` V2-03..V2-24 (V2-25 does not exist) is fixed or
      by-design at HEAD. Wave 17 additionally found and fixed a **new** defect of
      the same class as V2-18: a non-finite public `restitution`/`friction`
      poisoned the solver (`restitution = inf` produced a NaN velocity).
      `pair_restitution`/`pair_friction` now sanitise both contact builders and
      the solver refuses a non-finite impulse (`crates/physics/src/world.rs`,
      `non_finite_restitution_does_not_poison_velocity`), and `RigidBody::get_aabb`
      documents its finite plane-slab contract (`crates/physics/src/body.rs:117-127`,
      pin `:178`).
    Remaining (performance, not correctness): the cloth broadphase still allocates
    its expanded-collider list per `collide()`, and `Heightfield::raycast` pays a
    per-ray O(N) Y-slab scan through `bounds()`.
23. **Render residuals beyond the CSM/TAA/post waves — mostly RESOLVED**:
    wave6 F2/S1 (`686ed19`), wave10 B1/B2 (`c543f6b`) and wave15 F1 (`fb4a23d`)
    landed pre-sync; wave9 M3/M4/M5 fixed by `a611c00` — light params are
    read-only through `Deref` (`crates/render/src/light.rs:50-95`, compile-fail
    pin `:58-62`), GLSL bones clamp in float space (`pbr_pipeline.rs:63`, test
    `:510`), `non_negative` caps `+inf` (`:189`, test `:528`). Wave 17 closed the
    open L7 hop, measured F5 and confirmed F4:
    - **L7 — `detail_scale`/`wrinkle_strength` are authored from assets now.**
      The consumer side already sanitised (`MaterialScalar`: absent → 1.0, value →
      clamped, malformed → 0.0, `gpu_deferred.rs:2137-2170`, fed through
      `material_scalar_property`/`wrinkle_strength`); `GltfMaterialExtras
      { detail_scale, wrinkle_strength }` is parsed from glTF `materials[].extras`
      under `DETAIL_SCALE_KEY`/`WRINKLE_STRENGTH_KEY` and re-exported
      (`crates/asset/src/model.rs`, `loader.rs`, `lib.rs`, three new pins), and
      `DetailBinding::resolve` (`deferred.rs:2260`) is the single place that
      combines authored and runtime values.
    - **F5 — measured, not argued.** F5 is one canonical normal-offset rule on
      both paths (`MIN_SHADOW_NORMAL_OFFSET` + `shadow_normal_offset`,
      `deferred.rs:781,791`, the same constants in the GLSL,
      `gpu_deferred.rs:396`) with `ShadowMap::texel_world` fed from the same fit
      the GPU uploads (`deferred.rs:199,804-838`). The `#[ignore]`d desktop-GL
      parity harness was run on 2026-12-14: `mae 0.0001` / `p95 0.0004` on the
      base single-map scene — **unchanged** from the recorded baseline — TAA
      variant 0.0098 (threshold 0.02), every focused scene unchanged or better,
      and the multi-cascade no-GL oracle
      `gpu_and_software_fit_the_same_multi_cascade_scheme`
      (`gpu_deferred.rs:6002`) is green. Not CI-enforceable: that harness needs a
      GL context, so the automated gate is compile + unit only.
    - **F4 — already fixed at HEAD** (`66bb2da`): `render_for_overlays(..) -> Mat4`
      returns the exact TAA-jittered projection, so nothing in
      `prologue/src/render.rs` inverts a view-projection any more and no stale-copy
      fallback is needed.
    - **Image export no longer materialises the whole image**: `save_ppm`
      validates dimensions and buffer length before it creates the file and
      streams one reusable RGB row (`crates/render/src/rasterizer.rs:145`, pins
      `ppm_export_is_byte_identical_to_the_whole_image_encoding`,
      `ppm_export_validates_before_truncation`).
    Remaining: wave-16 F7 (Low) — the TAA ramp's "exact mean" documentation
    caveat. CSM-side remainders are listed under item 11.
24. **Terrain-integration residuals — RESOLVED (wave 17)**:
    `qa-terrain-integration.md` F6–F14 are traced at HEAD and fixed: world-space
    raycast distances (`prologue/src/collision.rs:795-822`), an LOS fingerprint
    over every sample with coverage (`level.rs:303-369`), exact triangle DDA
    instead of half-cell marching (`collision.rs:846-964,1009-1081`, oracle test
    `:1871`), footprint clipping with an integer DDA and an iteration guard
    (`:872-962`, test `:2221`), spawn re-resolution (`:1256-1293`), one
    `GroundProbe` form (`level.rs:808-823`), bounds validation and rectangle
    painting (`level.rs:610-692`, tests `:2241,2260`), and install-time NaN
    sanitising (`level.rs:323-341`). Wave 17 closed two leaks on top:
    - `TerrainChunk::height_at_lod` returned `Some(NaN)` for a decimated tier; it
      returns `None` now (`crates/world/src/terrain.rs`,
      `lod_height_query_does_not_leak_non_finite_samples`).
    - **Where ground exists is now one rule: the level bounds are the
      authority.** `Level::fit_bounds_to_geometry` grows `procedural()`'s envelope
      to the level's own geometry (the street slab reaches x = ±220, z = -450
      while the literal said ±200/-400), `level_data::load_from_json` fits the
      bounds to the authored manifest instead of inheriting the procedural
      rectangle, and `raycast_terrain` clips its march to bounds ∩ heightfield
      footprint via `terrain_query_rect`. Pinned by
      `terrain_rays_and_point_queries_agree_on_where_ground_exists`,
      `procedural_bounds_contain_the_street_slab`,
      `fitted_bounds_grow_to_the_geometry_and_keep_the_envelope` and
      `geometry_bounds_cover_colliders_and_static_vertices`. Note for harnesses
      and parity scenes: read `level.bounds_min`/`bounds_max`, never the old
      literal rectangle.
25. **Input/rebinding residuals — PARTIAL**: wave7 F4 fixed by `5644046`
    pre-sync; wave7 F5 and wave4 IN-1 fixed by `8cfc8cb` — cumulative
    look shares sum back exactly (`prologue/src/app.rs:1629-1632`, test
    `:2192`), the zero-frame budget is checked before any presentation
    (`app.rs:438`, tests `:2150,2162`), and modifier holding is
    device-scoped (`crates/input/src/input_system.rs:536,547`). Remaining:
    re-audit `qa-rebinding.md`/`qa-input.md` — untraced.
26. **World re-audit remainders (population/navigation/RPF IO/YCD) — PARTIAL**:
    wave9 M6 (`2fe28f6`) and population spawn clearance (`dd78952`) landed
    pre-sync; wave9 L3 fixed by `10a5146` — resident incumbency bonus so cutoff
    sectors stop thrashing (`crates/asset/src/smart_streamer.rs:25-30,258`, test
    `:456`). Wave 17 traced the navigation and population lows and closed the
    silent-behaviour gaps with contracts plus pins instead of code churn:
    `NavGrid::new`'s silent repair is documented (with `# Panics`), the
    `NAV_SCRATCH` re-entrancy rule is stated (`crates/world/src/navigation.rs`),
    and `deterministic_escape`'s tie-break is documented and pinned
    (`population.rs`); V2-13/14/19 and V2-24 were verified fixed in the same pass.
    Remaining: population F11/F12/F16/F18 stay untraced, and the RPF-IO/YCD lows
    are tracked under item 27.
27. **Lower queue — mostly RESOLVED (wave 17)**:
    - **Plugin JS 1a/1b/1c and JS-2 fixed** in
      `.opencode/plugins/ferge-routing/index.js`: `replay` was split into
      `replayRaw` so routing no longer re-applies a recorded call. Pinned by
      `.opencode/tests/ferge-routing.test.mjs` — 13/13 pass, and 4 of them fail
      against the HEAD bytes.
    - **`docs/render_frame.bmp` provenance recorded**: it is a *tracked* artifact
      referenced by ten documents and by `prologue/src/main.rs`; the ignored
      artifact is `docs/aaa_gameplay_frame.bmp` (`.gitignore:49`). Nothing to
      prune.
    - **`tools/gta_live_probe.ps1` gated**: `capture` and `key` refuse before any
      Win32 registration or process lookup unless `-AllowInteractive` is passed,
      so a read-only probe cannot key the running game; `status` is untouched and
      `tools/measure_engine_processes.ps1` states its non-intrusive contract.
    - **Minimal 2-peer multiplayer exists.** `prologue/src/netplay.rs` drives two
      `NetplaySession`s over `ow_net`'s reliable channel: host-authoritative
      snapshot deltas against a running baseline, a peer that applies them to a
      caller-owned entity list (`apply_remote`), a fixed-tick counter driven from
      the caller's clock, bounded local input, typed errors
      (`NetplayError`/`NetplayEvent`) and a `NetplayMode::Disabled` path that
      leaves single-player untouched. Two-peer convergence is pinned in-module
      (11 tests) and from outside the crate (`prologue/tests/netplay_tests.rs`,
      3 tests), including the in-process deterministic transport
      (`NetplaySession::pair`). Its module doc states the limits plainly: two
      peers, no server loop or matchmaking, no prediction/reconciliation, no
      input protocol, no NAT traversal.
    Remaining: wave7 F6 (Low) — CLI `=` path forms still take the value verbatim,
    empty included (`prologue/src/main.rs:98-105`), and `next_value` still accepts
    single-dash values (`:121-130`); wave7 F7 (Low) — smoke validation checks
    finiteness only, no value ranges (`prologue/src/smoke.rs:62-70`); `.ycd`
    YCD-8–13 remainder and the converter lows.