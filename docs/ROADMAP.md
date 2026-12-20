# Ferge Roadmap

Living backlog for the engine, kept in sync with merged commits. "Done" means
implemented, tested and merged.

[Current work](#current-work-against-gta-v-rage) · [Outstanding constraints](#blocked-or-out-of-scope)

## Done (highlights)

- **Wave 22 — the transport header is authenticated (`security-net` #4, wire
  version 4)** (design/decision record: `docs/design/net-transport-auth.md`).
  The 20-byte transport header (`sequence`, `ack`, `ack_bits`, `cumulative_ack`)
  was written and believed in the clear, so a forged `cumulative_ack` retired
  the whole in-flight window silently and a forged `ack` made "reliable" data
  vanish permanently. It now carries a 16-byte HMAC-SHA256 tag over the header
  plus the payload length, under a key derived from the established session key
  by HKDF-SHA256 with a purpose salt and a per-direction label
  (`ferge-net-thdr-<c2s|s2c>-v1`), installed with
  `ReliableChannel::set_header_auth` from `Session::local_header_key` /
  `peer_header_key` and dropped with `clear_header_auth` on re-handshake. The
  AEAD itself could not be the tag: its nonce is a pure function of
  `(role, epoch, sequence)` and the transport reuses sequence numbers for
  retransmissions and ACK-only datagrams. The wire version was bumped as the
  design's option 1: a tagged datagram uses magic `FGT2`, an unkeyed channel
  keeps `FGT1` (the plain in-process netplay constructors have no session
  key; production netplay uses the authenticated path, see below), and
  `PROTOCOL_VERSION = 4` refuses v3 peers loudly instead of serving them an
  unauthenticated header; v2 stays the documented legacy path and never
  receives tagged datagrams. Pins (`header_auth_tests`, `crates/net/src/transport.rs`):
  RFC 4231 vectors for the primitive, every header byte mutated with
  `stats()/next_expected()/delivered` unchanged, the forged `cumulative_ack`
  with its failing-first plain control, reflection between directions, the
  named `UnsupportedVersion` refusal of `FGT1` on a keyed channel with a plain
  control, and a measured tag cost (16 bytes; CPU next to a ChaCha20-Poly1305
  seal of the same payload). Scope stated in the design: this protects
  post-handshake datagrams; HELLO/challenge/WELCOME stay end-to-end protected
  by the transcript but not per frame. The closing claim that netplay stayed
  plain is superseded: production netplay now composes a session over the
  transport (`NetplaySession::new_authenticated`, `prologue/src/app.rs:415`,
  `af67f96`/`8ae431f`), while an unkeyed channel still uses `FGT1`.

- **Wave 21 — the in-band rekey is deleted, not repaired** (`security-net` #7;
  record: `docs/reviews/wave-20-net.md` §#7, contract:
  `docs/design/net-authentication.md` §6). The decision was made in wave 20 and
  implemented here: `TAG_REKEY`, `rekey()`, `rotate()`, `install_next_epoch()`,
  `next_key()`, `REKEY_LABEL`, `REKEY_HIGH_WATER` and the previous-epoch
  key/window are gone, and rotation is a caller-driven re-handshake with fresh
  ephemerals. The reason is a measurement, not taste: the control channel is UDP
  and was unauthenticated at the time (#4 has since authenticated its header,
  wave 22), so repairing the rekey
  meant building a reliable sub-protocol — ACK, retry, two-epoch grace — inside
  the one layer with no authentication, to save one handshake. Three things make
  the deletion safe rather than merely smaller: **tag 7 is reserved forever** as
  `TAG_RETIRED_REKEY` and a frame that carries it is refused with a typed
  terminal `SessionOutput::Fault(SessionFault::RemovedMessage { tag: 7 })`, so
  an older peer's rotation is reported instead of silently swallowed and a future
  message can never take the value (both directions pinned, both shown failing
  first); **the wire version is not bumped**, and the argument is written from
  the code — the removed frame was in-channel and never negotiated, while a bump
  could only be a handshake-version bump that breaks every v3 peer including the
  ones that never rotated; and **rotation is pinned to keep working**, twice —
  once as a pure session pair and once over the lossy loopback with the real
  ChaCha20-Poly1305/X25519 stack, asserting the session id changes, a
  pre-rotation frame does not open, and payload flows again. Eight tests left
  with the behaviour they tested and five replaced them. Post-compromise
  recovery is a re-handshake: a fresh handshake generates new ephemerals and
  derives the key from a fresh DH shared secret
  (`crates/net/src/session.rs:526-541`, `crates/net/src/secure.rs:326`), so #8
  is narrowed to a trigger, not open: it applies only if in-band rotation ever
  returns, and then the ratchet must mix a fresh DH shared secret (acceptance
  criteria in `wave-20-net.md` §#8; design: `docs/design/net-authentication.md`
  §6 and D13).

- **Wave 20 — four items carried over from wave 19, closed with measurements**
  (records: `docs/reviews/wave-20-mission-panels.md`,
  `docs/reviews/wave-20-net.md`, `docs/reviews/wave-20-test-quality.md`,
  `docs/reviews/wave-20-arabic-docs.md`).
  1. **The mission end panels fit or refuse** — the same house rule the pause menu
     adopted in wave 19. Three axes were measured rather than guessed: the PASSED
     panel flips to a refusal card at 232 px of height (231 still shows it), the
     FAILED panel at 153 px, and a panel too narrow for its own title refuses at
     332/316 px of width. The reference rectangles at 1280×720 are unchanged to
     the pixel. The reported "22 px reason overflow at 640×480" did **not**
     reproduce with any reason the mission can produce today (the shipped strings
     are 31 characters, 279 px inside a 432 px inner width); the real defect is a
     contract hole — `reason` is a runtime `String` — and it was worse elsewhere:
     a 72-character reason ran 160.5 px past the panel at the *reference* size.
     The pins therefore use a long reason and a long single token, not today's
     literals.
  2. **`netplay.rs`'s inner delta-refusal path is pinned, and pinning it exposed a
     defect** — the `let _ = error; continue;` swallowed the refusal, so `poll`'s
     own documented promise that a datagram that arrives but cannot be used is
     counted in `dropped_datagrams` was false for exactly that case. It is now
     counted, which is what makes the path observable: revert the counter and the
     pin fails on the count, make the refusal fatal and it fails on the events.
     The same wave turned the two loopback-UDP silent skips into
     `FERGE_REQUIRE_LOOPBACK=1` loud failures, with both branches forced and
     printed in the record.
  3. **The `ow-render` suite was mutation-tested instead of eyeballed** — 22
     production mutations, 19 caught, and the three survivors were real coverage
     gaps (an index equal to `vertex_count`, shed order under memory pressure, a
     finite-but-singular lens with `near = 0`), each now pinned and re-verified
     `CAUGHT` under the same mutation. Two survivors were documented as genuine
     equivalent mutants rather than "strengthened" into something else. The
     headline is honest in the other direction too: this suite is mostly
     load-bearing, and wave 19's decorative pins were the outlier. The record also
     carries a method warning for anyone repeating it — restoring a mutated file
     with `File.Copy` preserves the backup's mtime, and cargo fingerprints on
     mtime, so the mutant's object code can survive the restore.
  4. **The Arabic document set stopped carrying numbers the English set had
     already retracted** — the "14 crates", the "100% pass rate on CI", and two
     benchmark rows whose `Mat4`/`Transform` timings the optimiser had deleted
     outright (they were recorded as "under 1 ns" because the work was removed, not
     because it was fast). Claims were reduced, not replaced: unmeasured numbers
     were deleted, historical ones were labelled with their run date, and the
     standing rule — no frame-rate, parity or performance claim against GTA V
     (RAGE) — is now stated in the Arabic set in the same words as the English one.

- **Wave 19 — HLSL authoring path alongside the Rust-embedded GLSL** (record:
  `docs/reviews/wave-19-hlsl.md`; contract: `docs/design/hlsl-shader-path.md`).
  Six shaders were ported to `shaders/hlsl/**` and cross-compiled offline
  (`dxc` → SPIR-V → `spirv-cross` → `#version 450` GLSL) into
  `shaders/generated/**`, chosen to cover failure modes rather than to be easy:
  ground-shadow vertex+fragment, sky-dome vertex+fragment, a fullscreen quad,
  and the 4-tap bloom downsample. The wave's durable output is the six traps it
  produced and documented with evidence (`shaders/README.md`): HLSL has no
  attribute slots, so `[[vk::location(n)]]` is mandatory; the generated
  row-major matrix form is *correct* and must not be "fixed"; `cbuffer` members
  need block-qualified upload names or the pass renders black silently; HLSL
  `max()` is lowered NaN-aware while GLSL `max` is not; a sampled texture is
  recombined into a renamed combined sampler; and the translation cache key is
  byte-sensitive while the output is not. Reproducibility is enforced by a
  pinned regeneration test rather than asserted, and the goldens are
  LF-normalised with `.gitattributes` keeping them that way. Honest limits, in
  the wave document: interface equivalence is **not** pixel equivalence, and in
  wave 19 no GPU parity run existed for any ported shader, so the derived arm
  stayed disabled. **Wave 23 finished the first arm**: the std140 uniform-block
  upload path landed in `gpu_deferred.rs` (block metadata pinned against the
  goldens), the pass binds and uploads through it in `prologue/src/render.rs`,
  and `HLSL_GROUND_SHADOW_ARM_ENABLED` became the first live arm (ground
  shadow).
  Both GPU oracles measure MAE 0.00000 with identical coverage (vehicle
  1946/1946 px, character 495/495 px; pass-level 10919/10919 px, MAE 0.000000 on
  a GL 4.6 Radeon RX 580), the negative control with the blocks unbound drew
  0 px at MAE 0.50793, and the prologue smoke render passes with the arm live.
  Below the version floor the Rust constant still runs, and the remaining
  passes still run their Rust constants. At most one shipped pass per wave may
  switch, only after the GPU oracle speaks.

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
  UDP, sessions with handshake/heartbeat/replay window/rotation (rotation is a
  caller-driven re-handshake since wave 21, `e705470`), production
  AEAD (ChaCha20-Poly1305) + X25519 behind the seam; AIMD congestion control
  with SACK fast retransmit and pacing, incl. the empty-shared-secret
  handshake fail-open fix (`d459d81`); protocol hardening — state gating,
  bounded queues, exact parsing, atomic deltas, proactive rekey (`c9c5426`;
  **removed in wave 21** — see the net entry below);
  pending-expiry latch, seal-time rekey reservation (also **removed in wave
  21**, `e705470`), exact queue bounds and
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
  green (`36dee4b`); a 1295-test suite measured back then is recorded with the
  QA rounds archived (`69ac385`) — that figure is superseded, and the current
  anchors live in `README.md` (Tests) rather than here.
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
  signatures, CONFIRM bodies, trust policy (`5aad55e`), later upgraded to **v3
  with a mandatory HELLO cookie** while legacy v2 peers stay unchallenged
  (`07c0f75`; see item 12 for the behaviour an embedder must expect) — and
  half-open zombie session rejection (`52873b8`); bounded RAGE inflate errors and per-format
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

## In flight at the 2026-12-20 (later) sync

The tree is deliberately dirty while a swarm wave runs: finished packages are
committed and pushed in batches, so any "in flight" list is a snapshot, not a
claim. At this sync:

- **Waves 24-27 are complete**: wave 24's thirty packages
  (`docs/reviews/wave-24-merges.md`), wave 25's nineteen
  (`docs/reviews/wave-25-merges.md`) and wave 26's twenty
  (`docs/reviews/wave-26-merges.md`) each have a merge record. Wave 23 had
  already closed the archived audit: every item 1-28 has an outcome (fixed with
  a pin, already fixed with evidence, by design with a contract, or routed),
  recorded in `docs/reviews/wave-23-merges.md`.
- **Wave 27**'s records are `docs/reviews/wave-27-triage.md`,
  `docs/reviews/wave-27-gpu-gate.md` and
  `docs/reviews/wave-27-verification.md`; its merge record is still to be
  written (W28-06).
- **Wave 28** is the next backlog: `docs/reviews/wave-28-triage.md` (2026-12-20,
  evidence read at `7899178`) ranks the remaining gaps and proposes 23 packages
  in four batches; they are dispatched as their dependencies free.
- The HLSL path covers 25 ported shader stages
  (`shaders/generated/*.glsl`, 25 checked-in goldens) and four arms are
  **live** (`crates/render/src/shader.rs:787,1041,1111,1381`): ground shadow
  (`HLSL_GROUND_SHADOW_ARM_ENABLED = true`, wave 23), the bloom downsample
  (`HLSL_DOWNSAMPLE_ARM_ENABLED = true`, wave 25), the sky dome
  (`HLSL_SKY_DOME_ARM_ENABLED = true`, wave 27) and the instanced district PBR
  (`HLSL_PBR_INSTANCED_ARM_ENABLED = true`, 2026-12-20, `ab592d1`), after their
  GPU oracles measured MAE 0 for the first three (ground shadow with identical
  coverage; downsample 0/1024 differing pixels; sky dome 0/65536 differing
  pixels in each of three environment modes,
  `docs/reviews/wave-27-gpu-gate.md:630-652`) and **MAE 0.274121 with worst
  channel delta 2** for the instanced PBR - interface-equivalent, not
  pixel-exact - over identical coverage (16376/16376 px, 0 missing, 0 extra;
  blocks-unbound control 0 px at MAE 104.983777, oracle
  `render::tests::hlsl_pbr_instanced_arm_matches_the_rust_constant_through_the_pass`
  at `prologue/src/render.rs:7849`); see `docs/design/hlsl-shader-path.md`.
- Nothing here is a final gate result for the current wave. The committed GPU
  gate run is `docs/reviews/wave-27-gpu-gate.md` (every `#[ignore]` attribute
  present at its HEAD has a row and passed on the desktop). The Lead re-runs
  `cargo test --workspace --no-fail-fast` and the workspace clippy after the
  last child reports; the count below is the latest mechanical anchor, not that
  run.

## Session baseline (2026-12-20)

- Older syncs' HEAD hashes are history; use `git log --oneline -1`. The wave-23
  to wave-26 work is pushed to `origin/main`.
- Full workspace gate after the wave-24/25 work: `cargo test --workspace
  --no-fail-fast -j 2` -> **4,260 passing, 0 failed across 60 test targets**,
  and `cargo clippy --workspace --all-targets -j 2 -- -D warnings` -> clean.
  This baseline is superseded by the green workspace gate at `99f44f0`
  (workspace tests exit 0 and workspace clippy exit 0, as stated by the wave-27
  brief; it was not re-run for this sync), and that in turn by the green
  workspace gate at `7899178` (workspace tests exit 0 and workspace clippy
  exit 0, as stated in the wave-28 brief; it was not re-run here either). An
  earlier run in this period failed
  only `async_streamer::tests::bounded_capacity_rejects_until_space_is_available`,
  a load-sensitive timeout that passes 5/5 alone and did not reproduce; it is
  recorded here rather than hidden.
- Mechanical anchors at `7899178` (the wave-28 triage's evidence commit):
  **4,438 `#[test]` matches** (`git grep -o '#\[test\]' HEAD -- '*.rs'`;
  `crates/` 2,833, `prologue/` 1,425, root `src/`+`tests/` 180 with the same
  command per pathspec; five matches are prose (`crates/asset/src/rpf.rs:2391`,
  `crates/gameplay/tests/script_vm_fuzz.rs:5`,
  `crates/net/tests/fuzz_decoders.rs:4`, `crates/net/tests/session_fuzz.rs:6`,
  `crates/render/src/gpu_deferred.rs:11517`), so 4,433 attributes) and
  **22 `#[ignore]` attributes** (`git grep -n '#\[ignore' HEAD -- '*.rs'`: 24 raw
  matches, two prose at `crates/shader/tests/pipeline.rs:7` and
  `prologue/tests/smoke_render.rs:4`; attributes by file: `gpu_deferred.rs` 12,
  `prologue/src/render.rs` 4, `smoke_render.rs` 2, `cloth.rs` 2,
  `rasterizer.rs` 1, `benchmark.rs` 1). Attribute counts are not passing counts.
  The 4,393 matches / 20 ignore attributes recorded at `41298f9`, the 4,291
  matches / 17 ignore attributes recorded at `114df66`, the 4,271 figure this
  paragraph used to carry, the 4,081/4,070 figures of the previous sync, the
  3,342 count of wave 23 and the 2,885 count at `547f6d4` are superseded.
- Model variants (2026-12-09 session note, environment state only): the
  session then used `opencode/muse-ember-1.1-free` /
  `opencode/subq-savant-1.4-free`. The routing plugin is tracked
  (`.opencode/plugins/ferge-routing/`, `4e12fd2`), but no tracked OpenCode
  config in this repo verifies current model availability; do not treat this
  as a repo fact.
## Current work against GTA V (RAGE)

The [comparison](../COMPARISON.md) and [runtime observations](RAGE_BINARY_NOTES.md#runtime-observations)
identify the Windows reference build and the limits of the evidence.
The following local changes on 2026-12-14 supersede the corresponding
findings in the archived audit below. See the [FreePi handoff](FREEPI_HANDOFF.md) for the verification state.

| Audit item | Change | Remaining scope |
|---|---|---|
| 7 | The two wheel sizes share lazy meshes. Hidden attached wheels skip initialization. The odometer and phase reduction use `f64`. | Consumers assigning an `f32` to the public odometer must convert it (`prologue/src/vehicles.rs:415`; the internal step widens at `:749-755`). |
| 13 | VM snapshots now bind to the serialized program using a cached SHA-256 digest. Changed bytecode, strings and native declarations fail before restore. | Hosts constructing snapshots must supply the new fingerprint and keep native implementations compatible. |
| 14 | Vehicle skeleton candidates use an eight-byte, case-insensitive tag including NUL. Deterministic boundary tests replace a timing ratio. The display loader can substitute zero for non-finite UV components and logs the count. | Strict cache readers still reject every non-finite component. Other assembly findings need review. |
| 15 | The Blender exporter includes both chunk headers in the total GLB length. The export smoke test checks header length and chunk boundaries. | Regenerate old malformed exports before use. The Rust container reader remains strict. |
| 17 | The animation API documents the parent-order precondition and invalid-input panic. | None: `qa-state-machine.md` is traced closed (wave 18, item 17), and the F2 end-to-end GLB check exists (`prologue/src/skinned.rs:4888`, pin `tracked_animation_glb_drives_the_animator_and_the_skinned_path`). |
| 22 | Native windows are thread-affine. Compile-fail tests cover both traits. Cloth collision reuses its expanded bounds. | None: the platform/physics remainder was traced resolved in wave 17 (item 22; `888917f` removed the `Send`/`Sync` impls, `3532aaf` fixed clip ownership, compile-fail pins `crates/platform/src/window.rs:514-522`). |
| 23 | Deferred rendering returns the exact projection to overlays. BMP output reuses one row. TAA documentation explains clipping and rejection. | None: detail/wrinkle controls are authored from glTF material extras (`GltfMaterialExtras`, `crates/asset/src/model.rs:283-330`, wave 17) and carried to the deferred and forward paths (`crates/render/src/deferred.rs:2911`, `bacf659`; `a25cffd`). |
| 24 | Level rays already used world distances and terrain triangle traversal. Extreme finite input scales and near-unit cutoffs now have tests. | None: LOS invalidation and the remaining integration cases were traced in wave 17 (item 24; memo fingerprint `prologue/src/collision.rs:483-549`, cop LOS cache `prologue/src/actors.rs:939-952`). |
| 27 | Path flags reject empty values and missing values before short flags. Smoke validation checks durations and accuracy bounds. | None: two-peer co-op netplay exists (`prologue/src/netplay.rs`), the converter lows are closed (`docs/reviews/qa-ycd-reaudit.md:192-211`, fixed by `e24fe62`), the `.ycd` YCD-8-13 rows are closed in the same re-audit, and the tooling items are recorded fixed in item 27 (`.opencode/tests/ferge-routing.test.mjs`, `tools/gta_live_probe.ps1`). |

The current network protocol is v4 (`crates/net/src/auth.rs:49`) with legacy
v2 support (`:58`); v3 peers are refused. The HELLO cookie challenge is on by
default for servers (`crates/net/src/session.rs:421,1405`) and never applies
to v2 peers; `Session::without_hello_cookie`/`SessionTable::without_hello_cookie`
turn it off. See item 12.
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
10. **HUD extras residual (High HUD-F01/F-06 residual) — RESOLVED**: blips
    headline done (`4f9eaed`), projection hardened (`ddbb701`), and the
    four named residuals fixed in this range — fractional wanted and
    headshot markers (`67e232a`; `wanted_display()` feed
    `prologue/src/app.rs:1431`, `hits.hit(feedback.headshot())` `:1437`),
    `push_blip` now validates anchor, source and difference (`app.rs:1346-1356`),
    and retained command text buffers are reused across layouts with the
    allocation claim restated (`ecb5b58`; `prologue/src/ui.rs:898`,
    `prologue/src/hud.rs:3-7`). Wave 18 re-traced all of `qa-hud.md`
    F-06/F-09–F-19 at HEAD `547f6d4`: **every one is fixed, each with a pin
    that asserts the specific contract** — state moved into caller-owned
    `HudExtras` with real `dt`/reset wiring (`prologue/src/hud.rs:1214-1264`,
    `app.rs:641,1311,1450`), overflow-safe `clamp_to_disc` (`:939-971`),
    damage accumulation with fade-before-kick (`:451-486`), ammo mutual
    constraints (`:1167-1203`), pulse hysteresis anchored on the last pulse
    (`:687`), linear band width with inset side bands (`:399-427`),
    oldest-first markers with the crosshair gap and `show_crosshair` gate
    (`:595,1460,1534`), exact half-plane star clipping (`:1609`), private
    sanitised `reload` (`:1112-1140`), reused text buffers (`:1112,1351`),
    one documented non-finite policy (`:311-318`), and named blip kinds with
    `blip_relative` and a `wanted_exact` that cannot resurrect the end-screen
    rule (`:975-1001,1492-1501`). Wave-2 F8 (pause ageing) closed by wave 18
    lane F1. Wave 18 also fixed four **fixed-pixel placements that left the
    viewport** — status line (`win_w - 168` started at `x = -8` on a 160 px
    window and silently capped the readout at 28 glyphs), subtitle/prompt
    panels (a 50-glyph prompt at `x = -79` on 320 px), speedo panel
    (origin `(94, -22)` on 320×200) and pause panel (origin `(-70, -30)` on
    500×400) — now pure helpers `centered_x`/`right_aligned_x`/
    `centered_origin`/`anchored_origin` with a 4 px `SAFE_INSET`, pins
    `status_line_stays_inside_the_safe_area_at_any_width`,
    `long_prompts_and_subtitles_stay_inside_the_viewport`,
    `speedo_panel_stays_inside_the_viewport`,
    `pause_panel_origin_never_leaves_the_screen` (the 1280×720 layout is
    byte-identical and asserted by exact `Rect`/`Vec2` equality). Remaining:
    nothing in `hud.rs`; the pause-menu **row flow** that assumed ≥460 px of
    height is closed - the compact layout scrolls a whole-item window
    (`prologue/src/menu.rs`, pin
    `navigation_walks_every_page_and_keeps_fit_or_refuse`, `7d008c0`).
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
    - **CSM-4 parity half — CLOSED (wave 18).** Of the four
      `ShadowPass::new(1024, 1)` sites, three are deliberate (the pass-timing
      sweep at `:671`, the base parity scene at `:929` whose GPU lighting submits
      no cascades, and the point-cube depth probe at `:1255`); the fourth
      (`software_lighting`, `:2248`) was an unrevised default that made a
      multi-cascade parity scene impossible. Cascade count is now an explicit
      per-scene parameter, the seven existing scenes pass `1` explicitly and are
      unchanged, and a new focused scene `parity_scene_cascaded_shadows` fits the
      shipped 4-cascade scheme on both paths from one pass. Measured: MAE 0.0002,
      p95 0.0005, edge MAE 0.0011, coverage 165 763 px on both paths, geometry
      0/601 mismatch. The scene carries a permanent in-scene **mutation control**:
      the pre-fix configuration (CPU 1 map vs GPU 4 cascades) must diverge
      (interior max 0.2856) or the gate fails. `pass.rs` also gained
      `execute_renders_the_same_perspective_cascades_the_pass_fits` (normal
      suite, no GL).
    - **CSM-15 — CLOSED (wave 18).** Sampling now derives the map from the
      cascade's position in the published slice; `Cascade::index` is metadata and
      the lighting helper and `directional_factor_at_depth` use one shared
      `select_cascade_position`. Reachability was real because `Cascade`'s fields
      are public and `set_cascades` accepts any list, while the write side zips
      positionally; a `debug_assert_eq!` now makes a mismatched index loud.
      Pin: `sampling_follows_cascade_position_not_the_index_field` (both sites
      reverted one at a time returned 1.0 where 0.0 is required).
    - **CSM-16 — CLOSED (wave 18).** The software cascaded pass rejects a caster
      per cascade when its world AABB misses that cascade's light volume; the
      result is bit-identical with culling on and off (depth texels and lighting
      pixels), and the counters show 15 of 20 caster×cascade pairs skipped on the
      long-range scene. Pin: `per_cascade_culling_rejects_casters_and_changes_no_texel`,
      whose ±0.6 sensitivity perturbation fails with "cascade 3 differs in 16
      depth texels". Timing was deliberately not asserted in a unit test.
    Both remainders closed in wave 23. The software 4-cascade timing line
    already existed (`b3c1a09`, 16.55 ms/frame this run) and the GPU/shipped
    path now has its own: 21.01 ms/frame vs 12.53 for a single map (+8.48),
    printed as a separate metric and never mixed into the total. The
    `scene_bounds` growth was the real defect: caster AABBs widened every
    cascade's *lateral* box even when the caster's light-space projection could
    never reach the slice. Growth is now reachability-filtered (only the depth
    range grows, and only for overlapping casters), pin
    `scene_bounds_never_widen_the_lateral_box`; measured per-cascade texel
    0.142/0.280/0.551/2.172 now vs 0.570/0.655/0.783/2.172 before, i.e. the
    first three cascades were 4.0x/2.3x/1.4x coarser for no coverage gain. The
    4-cascade parity scene is unchanged (MAE 0.0002 over 165 763 px).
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
      latches `Closed` (**both rekey clauses describe code that wave 21
      deleted; they were true at `2361dc1` and are kept here as the history
      they are**), and the UDP receive buffer is sized
      `HEADER_BYTES + min(max_payload, MAX_UDP_PAYLOAD)`.
    Security-net lows: **traced in wave 23 and closed at HEAD** — #12 is
    latched at the sequence ceiling instead of wrapping (`3d6a0a0`,
    `b886f03`), #14's crypto wrappers return `None`/empty sentinels instead of
    panicking (`b886f03`), #15 rejects trailing bytes and applies deltas
    validate-then-commit (`c9c5426`, `5aad55e`, `64ebff1`). Fuzz targets: a
    deterministic in-tree runner now exists (`crates/net/tests/fuzz_decoders.rs`,
    no new dependency) over the datagram, message and delta decoders with an
    allocation budget and re-encode round-trips; it proved itself by catching a
    temporarily removed entry-count guard. Session-parser fuzzing landed too
    (`crates/net/tests/session_fuzz.rs`, 2624 inputs over every documented
    session state, allocation-budgeted and round-tripping); it found no
    production defect.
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
    VM2-01–VM2-05/W3 are not open either. Wave 18 re-walked all fourteen findings
    to a fix site plus a pin and confirmed it: VM2-01/02/03/04/05 also carry
    pins (`snapshot_after_fiber_handoff_keeps_the_pending_wait`,
    `restore_rejects_mid_instruction_pc_and_return_pc`,
    `mixed_int_float_comparison_is_exact_beyond_2_pow_53`,
    `zero_budget_run_preserves_a_pending_wait`,
    `call_with_more_arguments_than_locals_is_rejected`), as do VM2-06/07/08/09/11,
    and VM2-10/13/14 are accepted documented decisions.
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
    a const assert keeps the crest under `WATER_LEVEL`. Of the residuals that
    left the water-surface layer rather than being open, F8's per-frame
    `Vec<GpuObject>` is now closed: `MeshBatch` owns the GPU
    buffers across frames (`crates/render/src/gpu_mesh.rs:746`), and the water
    pass reuses `water_batch`
    (`prologue/src/render.rs:2015,2427,3450-3451`). F9/F11/F14 remain
    vehicle/actor state in `vehicles.rs`/`mission.rs`, tracked under items 7,
    21.
17. **Animation state machine + ped animator — PARTIAL**: persisted
    per-layer machines (`f3f1bf2`) and retarget ranking (`9a72912`) landed
    pre-sync; ped-animator F14 and wave-14 F5 fixed by `a182459` — the
    shipped ped is driven through a production `PedAnimator` caller
    (`prologue/src/actors.rs:100,334-359`) and the required-joints gate
    now includes the spine/neck chain (`prologue/src/gta_rig.rs:24-26`,
    test `:315`). **`qa-state-machine.md` is traced and closed (wave 18)**: its
    F1–F16 are fixed by `8381677` (mismatched bone-count layers, wildcard
    self-transitions, NaN policy, authored-bone compositing, event semantics) and
    persisted per-layer machines by `f3f1bf2`, each with a named pin — e.g.
    `layers_composite_over_the_base_bone_count`, `any_self_transition_does_not_restart_the_state`,
    `nan_parameters_and_thresholds_behave_as_zero`, `event_times_are_clamped_to_the_unit_range`,
    `equal_priority_uses_declaration_order`. Wave 18 also closed the two
    animation modules that had **no tests at all** (`skinning.rs`, `blend_tree.rs`)
    after fixing four panics on asset-shaped data (a vertex count beyond the mesh
    buffers, an out-of-range bone index in both the position and normal paths, NaN
    weights reaching the accumulator), a `normalize` that spread one NaN to every
    influence and could overflow an `f32` sum, and a `decompose_matrix` that
    rescaled valid columns from one shared fallback denominator — a half-turn
    about Z with a collapsed axis decomposed to identity. Each has a failing-first
    pin; `ow-animation` went 100 → 118 tests. **Remaining: nothing unfixed in
    `crates/animation/**`.** Wave 18 A4 traced `qa-animation.md` F1–F13 (fixed by
    `5873037`, `ca0e581`, `fee8565`) and the crate side of `qa-ped-animator.md`
    (fixed by `9fb6dfe`, `8381677`, `ca0e581`) and closed five defects that are
    in neither review: a NaN middle joint from a zero-length upper bone and a
    `safe_normalize` that handed back NaN instead of its own fallback in
    `solve_two_bone_ik`; a `Skeleton::depths` walk that panicked or hung on a
    malformed public hierarchy (production caller `BlendMask::from_subtree`);
    a `local_to_model_quat` that panicked where `local_to_model_into` truncates;
    and a `retarget_pose` that wrote a non-finite `root_motion_scale` into the
    root and every child through `target_global`. `ow-animation` went 118 → 126
    tests. The residue of `qa-ped-animator.md` was `prologue/src/skinned.rs`, and
    wave 18 traced it: **F1/F2/F3/F4/F6/F7/F10/F11/F12 are fixed there and
    pinned**, and **F14 is stale** — the shipped ped draws through
    `PedAnimator::from_model` (`prologue/src/actors.rs:344-403`), so these are
    player-visible fixes, not latent ones. The heaviest two are F2 (bind-seeded
    channels made the authorship guard a no-op on the *entire* production bank,
    so aim overrode bones its clip never keyed) and F10 (a GTA-named rig
    produced an all-zero upper-body mask, hiding the aim layer completely).
    Wave 18 added three pins for the review's own coverage gaps (per-component
    authorship, the aim ease against `MAX_FRAME_DT`, and an upper-layer switch
    not stalling the locomotion layer), each proven by mutation. Remaining in
    this area: F2's asset end-to-end check needs an animation GLB in the tree.
    The missing idle clip is no longer remaining: `complete_ped_bank`
    synthesises it from walk as a held loop-average stance (pin
    `complete_ped_bank_synthesises_the_missing_idle_from_walk`,
    `prologue/src/assets.rs:3297`). The `.ycd` per-frame
    encode ceiling stays as recorded.
18. **RESOLVED** (vehicle v2 QA2-V01–V10): implicit wheel-spin solve,
    brake-to-stop pin and per-item regression sections verified at HEAD in
    `211a54a`; see Done. **One row was overclaimed and is corrected in wave 18:**
    QA2-V06 ("ABS modulates the handbrake") was closed by a pin that drove the
    handbrake *without* the service pedal, where ABS cannot be available by
    construction, so it asserted the availability fix and never the scaling.
    The scaling was still wrong: `total_brake * brake_scale` multiplied service
    **and** handbrake by the ABS pressure, contradicting the comment above it
    that the handbrake is a mechanical lock. Combined brake+handbrake — the
    drift entry, and `prologue/src/vehicles.rs:478` on a destroyed car — spun a
    locked rear wheel up to 11.77 rad/s. `brake_scale` now scales the service
    brake only and both ABS targets use `service_torque`
    (`crates/gameplay/src/handling.rs:721-768`), pinned by
    `abs_leaves_the_handbrake_locked_when_the_service_brake_is_modulating`
    (ABS-off is the control, so the pin cannot pass by the car not moving).
    QA2-V07 is closed on the symptom via the `MAX_LINEAR_SPEED` clamp with no
    change to drag or handling baseline; `qa-vehicle.md` V01–V15 are verified
    closed at HEAD except V13 (grip-curve shape, by design: piecewise curve
    with the reported slip clamped to `MAX_REPORTED_SLIP`) and V12 (friction
    ellipse implemented at `handling.rs:849-854`, unpinned because per-wheel
    force is not exposed). Wave 18 changed *which* component ABS scales, not the
    handling feel.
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
    (`crates/audio/src/audio_system.rs`). **Correction (wave 18 A3):** the
    fixes and all thirteen `qa-master-bus.md` pins landed in `bbbe58e`
    (F1–F13, including the post-bus master fader of F5 and the `1.0 - 1e-6`
    limiter guard of F6, mutation-proved by setting the guard to `1.0`), and
    the `qa-audio-v2.md` lows in `cf07146`/`d74fe2d`/`0102509`; wave 17
    re-traced them, it did not fix them. Wave 18 re-traced all 37 audio
    findings — 33 fixed with a named pin, 4 by design and quoted — and found
    one defect **in no review**: a multichannel *source* was mixed from its
    first two channels only, so a quad/5.1 asset lost its rear and centre
    content. Channels ≥2 are now folded into both front channels at −3 dB
    before the occlusion filter (pin
    `a_surround_source_is_downmixed_instead_of_dropped`, which observes
    "the rear channels were dropped: stereo peak 0" without the fix), with
    `a_sound_at_another_sample_rate_is_resampled_over_its_real_duration` and
    `the_reverb_return_is_processed_by_the_master_bus` (master-bus F11)
    alongside. The `wav.rs` block-alignment residual is **resolved**: the
    public `WavError::BlockAlign { .. }` variant now names the block, not the
    bit depth (`58eea00`, pinned by
    `a_short_block_align_names_the_block_not_the_bit_depth`), and
    `UnsupportedBits` keeps only its real meaning.
21. **Mission/weapons residuals — PARTIAL**: wave-11 M1–M3 (`3ed0362`) and
    contract edges (`c06b705`) landed pre-sync; wave-11 L1 fixed by `0165e5e` —
    Q-cycle now uses the cancelling switch like 1/2/3 with the result surfaced
    (`prologue/src/mission.rs:1810-1825`). Wave 17 fixed the `qa-weapons.md` W07
    documentation defect — `capsule_normal` no longer claims a unit normal it
    does not return (`prologue/src/weapons.rs`) — and confirmed that the
    destroyed-car state residual (steer/odometer/health across a wreck) belongs
    to `vehicles.rs`/`mission.rs` here, not to the water layer. The
    `qa-mission-weapons.md` F1/F3–F13, `qa-weapons.md` W06–W11 and
    `qa-prologue-v2.md` F1–F6 re-audit landed:
    `docs/reviews/qa-item21-reaudit.md` records 24 findings, all 24 CLOSED
    (0 open, 0 by design), each with a named pin or code cite. The pins are
    static evidence (present and blamed), not an observed test run.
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
    Performance follow-ups: the cloth broadphase allocation was already gone at
    HEAD (`888917f` reuses one scratch list; wave 23 added the steady-state
    no-realloc pin `broadphase_steady_state_does_not_reallocate`), and wave 23
    fixed `Heightfield::raycast`'s remaining per-ray `bounds()` scan: the 2-D DDA
    from `59897c5` was still calling the O(N) bounds once per ray, and the
    traversal is now bounded by the XZ footprint slab alone. Before the fix
    every ray paid one full `bounds()` scan - 65,536 height reads on a 256x256
    field, plus the per-cell samples - so 65,540 was a floor, not a mean. The
    pin `raycast_height_reads_are_bounded_by_the_traversal` counts reads through
    a test-only probe and asserts mean < 8192, worst < 16384 and at most 2112
    per ray (the package reported mean 36.5 / worst 288; the pin does not print
    them). The per-cell triangle tests reject above/below exactly, so the Y slab
    could only prune work, never change a result.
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
      `deferred.rs:811,821`, the same constants in the GLSL,
      `gpu_deferred.rs:651`) with `ShadowMap::texel_world` fed from the same fit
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
    Wave-16 F7 (Low, the TAA ramp's "exact mean" documentation caveat) is
    **closed**: `888917f` rewrote it at `gpu_deferred.rs:3692-3696` to say the
    weight is the running mean only for uninterrupted, unmodified history, and
    that reprojection, rejection and neighbourhood clipping change a pixel's
    actual history. Wave 23 re-ran the GPU parity harness at HEAD (Radeon RX 580,
    2026-12-17): concave-SSAO scene MAE 0.0001, p95 0.0005, edge MAE 0.0002,
    interior max 0.0693 < the unchanged 0.1 gate, coverage 254577/254577,
    geometry mismatch 0/932, no threshold relaxed. The one residual pixel
    (585,363) is a D24-vs-f32 depth tie at a box edge - two faces within a few
    depth steps - not a defect; the TAA-resolved variant's recorded residual
    (interior max 0.3345, MAE 0.0098) no longer reproduces at HEAD: it was a
    point-sampled-reference-era doc number, and (435,219) is the HDR-clamp
    history-rejection pixel fixed by `dd03b5f`. The re-run (wave 28) measures
    interior max 0.0202 at (161,274) < 0.15 and MAE 0.0050 against the
    supersampled reference (0.0013 against the software image) < 0.02, so the
    item is superseded, not queued.
    CSM-side remainders are listed under item 11.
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
    look shares sum back exactly (`fixed_step_input`/`look_share` in
    `prologue/src/app.rs`, test `a_multi_step_frame_rotates_the_camera_once`),
    the zero-frame budget is checked before any presentation
    (`frame_budget_spent` in `prologue/src/app.rs`, tests
    `a_zero_frame_budget_runs_no_frames` and
    `a_zero_frame_budget_presents_no_splash`), and modifier holding is
    device-scoped (`modifier_held`/`device_matches` in
    `crates/input/src/input_system.rs`). Remaining:
    **Traced in wave 18**: all ten `qa-input.md` findings are already fixed at
    HEAD with pinning tests (`5688c3a`, `596775a`/`a2d57a3`/`36f5576`, `c8ceefa`),
    and `qa-rebinding.md` F-05/F-07/F-08/F-09/F-10/F-15 are fixed or by design
    with pins (`d43bfe8`); the `#[path]` duplication of `action.rs` in the
    prologue is gone (the binding-model comment in `prologue/src/menu.rs`), so
    the two copies cannot drift.
    Two real defects were found and fixed: `InputSystem` could only add devices,
    so an unplugged gamepad kept its last sampled buttons and left its action
    `Held` for the rest of the session (`remove_keyboard`/`remove_mouse`/
    `remove_gamepad` plus the existing release reconciliation, three pins); and
    `NativeWindow` retained no focus/minimisation state while `is_key_down` OR'd
    the desktop-global `GetAsyncKeyState` unconditionally, so an unfocused or
    minimised window answered for keys held in other applications
    (`NativeWindow::is_key_down` and `key_down_state` in
    `crates/platform/src/window.rs`, two pins). Remaining:
    `qa-rebinding` F-01..F-15 are all closed as of wave 23. They were
    re-verified id by id: 14 already carried a pin asserting the specific
    contract (F-12, the once non-atomic `MenuKeys::read`, now
    `MenuKeys::from_held` in `prologue/src/menu.rs`, pinned by
    `menu_keys_derive_every_edge_from_one_snapshot`),
    and F-10 was the last real one - a later invalid `bind.*` value discarded
    an earlier valid one. `InputSettings::bindings` now keeps every candidate
    (`BindingOverrides`) and the menu falls back newest-first, reporting each
    rejected name; pins cover valid-then-invalid, valid-then-valid,
    invalid-then-valid and the round-trip.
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
    Remaining: the RPF-IO/YCD lows are tracked under item 27, and the terrain
    overlap determinism gap found in wave 17 is now **closed** (wave 18): the five
    streamer queries resolve an overlapping chunk by the **lowest `SectorId`**
    (`crates/world/src/terrain.rs:315-316,384`), so the answer no longer depends
    on `HashMap` iteration order, pinned by
    `terrain::tests::overlapping_chunks_resolve_by_lowest_sector_id` (`:632`,
    demonstrated failing pre-fix with `9 != 1`). Population F11/F12/F16/F18 were
    verified fixed at HEAD (`61b265c`; pins
    `head_on_pedestrians_sidestep`, `sidewalk_direction_fades_for_perpendicular_targets`,
    `wander_bearing_changes_between_arrivals`, `readding_node_preserves_connected_lanes`),
    as were the navigation lows (`90bc65a`/`37fd6fc`) and `Heightfield::raycast`'s
    O(N) Y-slab scan, replaced by a 2-D DDA (`59897c5`, `raycast_fuzz_matches_brute_force`)
    — though that DDA still paid one O(N) `bounds()` call per ray until wave 23
    removed it (see item 22's measurement).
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
    - **Two-peer co-op netplay is wired into the app.** `prologue/src/netplay.rs`
      drives two `NetplaySession`s over `ow_net`'s reliable channel:
      host-authoritative snapshot deltas against a running baseline, a peer that
      applies them to a caller-owned entity list (`apply_remote`), a fixed-tick
      counter driven from the caller's clock, bounded local input, typed errors
      (`NetplayError`/`NetplayEvent`) and a `NetplayMode::Disabled` path that
      leaves single-player untouched. Production code constructs the
      authenticated session (`NetplaySession::new_authenticated`,
      `prologue/src/app.rs:415`, `af67f96`), runs the co-op host/join driver
      (`prologue/src/app.rs:363-500`, `8ae431f`) and ships authoritative co-op
      combat with predicted weapons and forged-report rejection (`2dedbe8`);
      `--netplay` selects the mode. Two-peer convergence is pinned in-module and
      from outside the crate (`prologue/tests/netplay_tests.rs`, 3 tests),
      including the in-process deterministic transport (`NetplaySession::pair`)
      and the authenticated driver pin
      `the_authenticated_netplay_driver_replicates_the_host_world`
      (`prologue/src/app.rs:8624`). The remaining limits are stated as limits,
      not defects: two peers only, no server loop or matchmaking, no NAT
      traversal (`prologue/src/netplay.rs:100-129`), and remote entities lag one
      round trip.
    Remaining: none - the `.ycd` YCD-8-13 rows and the converter lows are **closed** (wave 26 re-audit: `docs/reviews/qa-ycd-reaudit.md`). For the record, wave7 F6/F7
    are fixed: inline empty values are rejected (`inline_path`,
    `prologue/src/main.rs:169-174`) and single-dash values refused
    (`next_value`, `:236-248`); smoke statistics validate against documented
    per-field ranges (`StatBounds`, `prologue/src/smoke.rs:53-83`)).
28. **Wave-18 residuals — mostly RESOLVED, five items open by decision**:
    - **Collider tag matrix (RESOLVED, one trade-off accepted).** "Solid" was
      three different questions answered inline in three places, and one of them
      — `Level::ground_height_with_step` — had no tag filter at all, so a **door
      top** counted as walkable ground while the capsule's vertical pass, the
      point probe and a hand-written assertion in `level_tests.rs:505` all said
      otherwise. The integration test that failed was *pinning the defect* (its
      own comment said "the probe has no tag filter, so it must still count").
      The rule now lives in one `impl ColliderTag`
      (`prologue/src/level.rs`): `supports_stance()` = `Solid | Floor`,
      `blocks_movement()` = `Solid`, `blocks_rays()` = `Solid | Door`. Five call
      sites were rewired behaviour-identically and `raycast_candidates` gained
      the only filter, so an **opened** door (retagged `Door → Floor` by
      `mission::open_vault`) stops blocking sight and fire while a closed one
      still does. Pins `a_door_top_is_not_ground` (`Some(3.3)` vs `Some(0.0)`
      pre-fix), `an_opened_door_does_not_block_sight_or_fire`, and
      `spawn_cops_lands_every_cop_clear_of_solids_and_on_terrain` (the spawn path
      behind `spawn_cops` had no test at all; pre-fix
      `cop spawned inside geometry: Vec3 { 2.5, 3.25, 0.35 }`).
      **Accepted trade-off, recorded in the `ColliderTag::Floor` docs**: a
      `Floor` is walkable and is not cover, so furniture-height floor colliders
      (the bank counters at `level.rs:1314`) no longer stop sight or fire.
      The clean fix is a fourth tag — `open_vault` retags to `OpenDoor`
      (stance-supporting, non-opaque) instead of `Floor` — which is a public
      enum change touching `mission.rs` and any `match` over the tag, so it was
      deliberately **not** taken at commit time. **Taken in wave 19**: an
      **opened** door (`Door → OpenDoor`) is not cover and not solid, and the
      three predicates are now exhaustive `match arms` so a fifth tag cannot
      compile without an answer; the honest history is that *before wave 18 the
      raycast had no tag filter at all*, so every collider stopped a ray — wave
      18 added the `blocks_rays` filter and wave 19 split the tag so that
      "opened door" and "floor" stop sharing one meaning. Also corrected in
      wave 19: a **closed** door has never blocked movement (`blocks_movement`
      is `Solid` only), the `rebuild_terrain` `Floor` filter is right because a
      heightfield must not depend on mission state rather than because of a
      3.6 m lift that the y=0 slab already prevents, and the tag matrix, the
      schema enum and the bake are each pinned.
    - **Vehicle ABS/handbrake — see item 18** (the one overclaimed V2 row).
    - **Prologue render pass hardening (RESOLVED).** Five defects, four of the
      silent kind: `Snow::set_intensity` stored `NaN` through `NaN.clamp(0,1)`
      and the count then truncated to zero, **vanishing the whole snow field**;
      `Snow::update` never re-centred after one NaN focus frame because every
      wrap comparison against NaN is false, so the field drifted out of view
      permanently; the billboard basis was raw gameplay camera state multiplied
      into every corner of a blended batch, so **one bad camera frame poisoned
      the whole batch** (`quad_basis` now mirrors `ow_render::particles`'
      contract without re-normalising, so sane output stays bit-identical);
      `build_snow` wrote non-finite flakes; and `draw_screen_flash`'s
      `if alpha <= 0.002` is false for NaN, letting a NaN alpha reach GL state
      as a full-screen flash. Pins in `prologue/src/{fx,render}.rs`. The
      review-of-record for the prologue's pass ordering is
      `docs/reviews/qa-prologue-render.md` — it did not exist before, because
      `qa-wave5-prologue.md` is a HUD/camera/audio review that never names
      `render.rs` or `fx.rs`.
    - **World camera lows (RESOLVED).** `qa-wave5-prologue.md` L-04
      (`(yaw + delta_yaw).rem_euclid(TAU)` with individually finite operands
      whose **sum** overflows to `+∞` → NaN), L-05 (unconditional
      `target_distance`/`fov_degrees` restore on Vehicle exit) and L-06
      (`base_pivot = target + (0, height_offset, 0)` summing two finite values
      into `+∞`) in `crates/world/src/camera.rs`. L-07 (the `0.999` pole switch)
      stays as documented-acceptable.
    - **HUD lows (RESOLVED).** L-02 (`hit_marker_segments` handled NaN but let
      `+∞` leak as an extent), L-03 (`reuse_optional_string`'s `None` arm freed
      the buffer the function exists to reuse) and M-01 (`hud.rs:5-7` claimed "a
      steady HUD allocates nothing per frame", which was not true of the code).
    - **Netplay consumer boundary (RESOLVED; was latent).** One packet from anyone
      who can reach the port could end a session through **three** independent
      paths: the transport error (closed in P4), `drain_transport` fatalising
      every recorded `TransportError` (a plain garbage datagram arrives as
      `ProtocolMismatch`, so drop-and-report became drop-and-teardown), and
      `poll` fatalising `NetMessage::decode`. Both now route through
      `is_discarded_datagram` — an explicit discardable list with a **wildcard
      that stays fatal**, so a future condition fails closed — with drops
      counted in `dropped_datagrams()` rather than swallowed. `PeerUnresponsive`
      keeps its `connected = false` and its error. Also fixed: `Ed25519Identity`
      existed but was never re-exported from `crates/net/src/lib.rs`, so the
      documented surface offered the `Identity` trait with no production
      implementor. The boundary is no longer latent: production code constructs
      the session (`NetplaySession::new_authenticated`,
      `prologue/src/app.rs:415`), and the drop-versus-fatal split is pinned by
      `a_rejected_datagram_does_not_end_the_session`,
      `a_delta_the_snapshot_cannot_apply_is_dropped_not_fatal` and
      `only_dead_channel_conditions_stay_fatal`
      (`prologue/src/netplay.rs:3602-3833`).
    - **Documentation claims audit (RESOLVED).** `README.md`, `COMPARISON.md`
      and `BENCHMARKS.md` carried claims that were false as written: "0
      warnings" (the workspace build emits one while a lane is mid-edit, so no
      absolute figure can be published), "only original source code" (11 tracked
      generated binaries), "**every** recovered structure is cross-checked" (the
      format notes' own rows say `[unverified - inference]`), and a 6.5×
      disagreement between two "measured" archive-throughput rows for the same
      read. `gpu_deferred.rs` claimed "a test pins the two together" for
      `MIN_SHADOW_NORMAL_OFFSET` and **no such test existed** — the software
      constant and the GLSL literal are independently declared. That pin is now
      real. `docs/reviews/clean-room.md` and `doc-drift.md` end in
      re-verification tables.
    - **Pause-menu row flow (RESOLVED, wave 26).** It used to start its
      contents at `y + 106` and break its rows below roughly 460 px of height
      (`prologue/src/menu.rs`), so a very small window clipped the list rather
      than scrolling it (package `menu-ui` in wave 23). The compact layout now
      scrolls a whole-item window, pinned by
      `navigation_walks_every_page_and_keeps_fit_or_refuse` (`7d008c0`).
    - **Open, not defects:** `security-net` #8
      (client identity, session-id width) is now **designed, not implemented**:
      `docs/design/net-client-identity.md` (wave 23) recommends keeping the
      32-bit session id (a routing label, 1.49e-8 collision per handshake at the
      64-session cap, refused never replaced) and adds client identity only at
      v5, via CONFIRM-attested identity, when a product feature and key custody
      exist. #4 landed in wave 22 (`docs/design/net-transport-auth.md`) and #7
      in wave 21 (`e705470`). See `docs/design/net-authentication.md` §10,
      which states the trusted-network assumption the shipped code makes.

## Blocked or out of scope

External constraints rather than backlog items: each needs data or a key the
tree cannot produce by itself.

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