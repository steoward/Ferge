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

Re-audited 2026-12-12 against HEAD `c06b705`
(`git log --oneline dd03c84..HEAD`, 67 commits including the prior roadmap
sync `2d9faa4`), by reading each item's cited file:line at HEAD and
`git log --oneline -- <file>` for its fixing commit (full per-item evidence
in `docs/reviews/next-reaudit.md`). Item numbering is retained 1–27 for
cross-reference stability; severity labels are current, so read the labels,
not the position. Counts: **5 RESOLVED** (pruned below and in Done), **21
PARTIAL** (headline fixed, named remainder verified still present at HEAD
with refreshed refs), **1 STILL OPEN** (item 8), **0 EXTERNAL/BLOCKED** in
this list (the Blocked section below is unchanged and externally blocked).
Pruned: item 3 PTFX mirror (`32b5da8`), item 5 byteStride + texture rect
(`0a599f6`, `234318e`), item 9 inventory I1/I2 (`944c449`, `3ed0362`,
`c06b705`), item 15 asset-pipeline ped/PTFX remainder (`73cec61`,
`2177434`), item 18 vehicle-v2 QA2-V01–V10 (`211a54a`). Wave-11..15 QA
reports were used as pointers only; every verdict was rechecked in HEAD
code. Only the named remainders below are still queued — do not treat the
original severities of pruned headlines as untouched.

1. **GLB loader residuals (Low, wave8 L1–L5) — PARTIAL**: L1 fixed by
   `0a599f6` — validator bounds buffer 0 by the supplied payload regardless
   of `uri` (`crates/asset/src/loader.rs:497-510`) and the decoder ignores
   `uri` the same way (`:703-710`); test `:961-984`. L5 fixed (single
   coherent bound comment `:497-505`). Remaining: L2 — a non-zero buffer's
   declaration still stands in the validator (`:508-510`) while the decoder
   returns `None` for every buffer `!= 0` (`:705-706`), so a second
   uri-less buffer loads but can never be decoded; L3 — the returned
   document still carries the understated `buffers[0].byteLength` (parsed
   `:119`, never rewritten to `binary_len`); L4 — tests `:935-958,961-984`
   pin the head/bound, not a tail read or the `end == binary_len` boundary
   for buffer 0 (the `44 == 44` case `:1171-1191` is a view boundary);
   plus wave-15 F4 (Low, new in `0a599f6`): a `uri` buffer 0 now vetoes the
   whole load (`:506-520`) where buffer `!= 0` still degrades per-accessor.
2. **Net TOFU residual — PARTIAL (case-fold and Ed25519 headlines DONE)**:
   `57530ce` matches the pin prefix case-insensitively
   (`crates/platform/src/settings.rs:324-331`, `eq_ignore_ascii_case`) and
   `bade86b` keeps it UTF-8-safe (`.get(..PIN_PREFIX.len())` `:326-331`);
   regression test `:1075-1082`. Production Ed25519 identity landed in
   `8bc7efd` (`crates/net/src/auth.rs:24-31` seam note;
   `crates/net/src/rustcrypto.rs:220,227,232,245`), closing NET-AUTH-F1.
   Remaining wave5 L6 (Low): in report mode
   (`crates/net/src/session.rs:1180-1186`, `handle_with_failures`) a
   HELLO reaching `WelcomeSent` with derived id 0 returns empty at
   `:1224-1226`, and id-collision (`:1228-1229`) and table-full
   (`:1238-1242`) drops are likewise silent — only non-`WelcomeSent`
   failures are reported (`:1215-1222`). Emit `(0, Failed(...))` for those
   three drops in report mode.
3. **PRUNED — RESOLVED** (PTFX anchored-curve mirror): scalar-run
   containment demotion in `32b5da8`; see Done and item 15 evidence in
   `docs/reviews/next-reaudit.md`.
4. **GL state restore incomplete (Medium, wave6 F3 + wave3 M2; Low L8) —
   PARTIAL**: VAO/attrib restore landed in `32ecdb2` (capture
   `crates/render/src/gpu_deferred.rs:2099-2109`, `VertexArrayState`
   `:5549-5603`). Remaining: (a) wave-14 F1 (Medium) — no
   `GL_ELEMENT_ARRAY_BUFFER_BINDING` capture or bind-0 for the frame, so
   client-index draws (`:2133-2138`, `object.indices.as_ptr()`) go through
   the caller's element buffer when a `GpuMesh` VAO is bound; (b) the
   guard restores only cull + VAO (`:2100-2109`) — FBO/viewport/program/
   blend/depth/clear/active-unit clobbered by the frame (`:2115-2123`)
   are still leaked as contract; (c) `ensure_cascade_targets` still runs
   before the guard (`:2070-2072` vs guard `:2089`; binds `:2755,2780`,
   leaves FBO 0 `:2795`); (d) L8 — `with_depth_readback` (`:5475-5506`)
   restores bindings only on the non-panic path (`:5501-5504`) and
   `read_point_shadow_face` (`:2979-2996`) still takes unchecked
   face/x/y. Capture/restore the element buffer and draw state, move
   cascade setup inside the guard, and guard the readback with RAII.
5. **PRUNED — RESOLVED** (glTF byteStride blindness + texture rect
   overflow): `0a599f6` (strided validation `loader.rs:541-581`, decoder
   `:710`) and `234318e` (`texture.rs:140-157,203-221,295`); see Done.
6. **Script-VM wait residuals (Medium wave4 VM-W1/VM-W2; Low VM-W3) —
   PARTIAL**: W1/W2 fixed by `63f11c9` — `ScriptFiber::restore_vm_snapshot`
   resyncs `wait_condition` (`crates/gameplay/src/script.rs:159-175`), the
   fiber adopts the VM's retained wait each tick (`:192-201`), and `run`
   honours retained waits via `poll_retained_wait` (`:1585-1623`, called
   `:1641-1644`). Remaining W3 (Low): `validate_snapshot` (`:2159-2206`)
   has no `Seconds(finite)` / `Frames(>0)` check — restore clones the wait
   unsanitised (`:2047`) and a bare-VM `Seconds(inf)` sticks in
   `poll_retained_wait` (`:1599-1606`) — and it still rejects the saturated
   counter (`:2081-2085`) its own live VM can produce by saturation
   (`:1657`; pinned by test `:3766`).
7. **Prologue vehicle residuals (Medium wave4 VEH-1/VEH-2; Lows) —
   PARTIAL**: VEH-1 fixed by `98ea09e` (destroyed branch runs the shared
   `settle_step` yaw/kerb sync, `prologue/src/vehicles.rs:459-476,544-569`);
   VEH-2 fixed by `d7bc175` (body/wheels/overlays anchored at `ground_y`,
   `:691-715,729`); lows also fixed there (wrecked sync `:1118-1122`,
   capped handling read `prologue/src/handling.rs:111-130`, NaN pedals and
   odometer `:456-458,481-483,533-542`). Remaining Low: `append_wheels`
   still builds `wheel_mesh` on every call (`vehicles.rs:966-968` — the
   "build once per car" comment has no cache behind it) and builds it even
   when every wheel is then skipped (`:980-982`, real model with all
   wheels attached); the odometer is still a public `f32` (`:371`).
8. **NG archive plaintext edge (Medium, wave5 F2) — STILL OPEN**:
   `crates/asset/src/rpf.rs` is untouched in `dd03c84..HEAD`. Encryption
   is parsed at `:367` with no early rejection; the
   `UnsupportedEncryption` branch sits inside the non-empty /
   root-not-directory checks (`:476-487`), so a crafted NG archive whose
   ciphertext root word equals the directory ident (`:421`,
   `0x7FFFFF00`) or with `entry_count=0` still reaches `Ok(archive)`
   (`:592`) and exposes fabricated entries via `entries()` (`:601-603`).
   Fix: return `UnsupportedEncryption` immediately after the header read
   when `!encryption.is_unencrypted()`, before TOC parse (`:371`).
9. **PRUNED — RESOLVED** (weapon inventory I1/I2): held-trigger block in
   every fire mode (`944c449`, `prologue/src/weapons.rs:626-648,577-593`),
   saturated-pickup non-consumption (`c06b705`, `:1163-1169`); see Done.
10. **HUD extras residual (High HUD-F01/F-06 residual) — PARTIAL**: blips
    headline done (`4f9eaed`; `mission_blips`
    `prologue/src/app.rs:1252-1291`) and minimap projection hardened in
    `ddbb701` (`prologue/src/hud.rs:851-916`). Remaining at HEAD:
    `wanted_exact` is still cast from the integer mission wanted
    (`app.rs:1316`, `mission.wanted as f32`; `mission.wanted: u32` at
    `prologue/src/mission.rs:255`) so fractional stars stay unreachable
    from the mission; hit markers still carry no headshot flag
    (`app.rs:1322-1324`, `extras.hits.hit(false)`); wave6 F7 (Low) —
    `push_blip` (`app.rs:1240-1244`) validates the source position only,
    not the player anchor or the difference (a non-finite anchor still
    collapses via `project_offset` returning zero,
    `hud.rs:851-860`); wave5-prologue M-01 (Medium) — the "allocates
    nothing per frame" claim (`hud.rs:3-7`) is still false at the command
    layer (retained text clones per layout, e.g.
    `prologue/src/ui.rs:1855,1920,1933-1934,1941`; `ui.rs` untouched in
    `dd03c84..HEAD`). Re-audit `qa-hud.md` F-06/F-09–F-19 and wave2 F8
    (pause ageing) against `aee0af8`/`8cc115c`/`ddbb701`.
11. **CSM residuals — PARTIAL**: headline CSM-1–CSM-4 done pre-sync;
    CSM-7 (uncapped cascade counts) fixed by `1500435`
    (`crates/render/src/shadow_map.rs:181,189-196,315,543`; test `:1088`).
    Remaining wave7 F3 (Medium): the generated-cascade audit test still
    applies only the first of the generator's three replacements
    (`crates/render/src/shader.rs:2118-2125` vs the three `.replace` calls
    in `crates/render/src/gpu_deferred.rs:671-680`), so typos in the
    cascade `shadow_factor` body or call-site replace pass it; F8 (Low) —
    `gpu_deferred_audit_lists_every_shipped_program` (`shader.rs:2061-2080`)
    derives the audited list from `gpu_deferred_programs()` itself, so a
    new shipped GLSL program added to `gpu_deferred.rs` but not to that
    list is missed (the hard-coded list catches list edits only).
    `shader.rs` is untouched in `dd03c84..HEAD`. Re-audit CSM-5 bias
    margin and CSM-8–17 against `1500435`/`ef6c6ca`.
12. **Network round-3 / security-net residuals beyond item 2 — PARTIAL**:
    landed since the last sync: production Ed25519 (`8bc7efd`), required
    secret forgetting (`055b8e3`; `crates/net/src/crypto.rs:160-217`),
    typed transcript/trust gating (`e36563d`), deterministic non-finite
    quantization (`3874082`), snapshot-cap pins (`78d3b2a`). Remaining:
    no stateless HELLO cookie/rate-limit — `crates/net/src/session.rs:1198-1248`
    admits every `WelcomeSent` HELLO straight into the table (`:1247`)
    and no cookie/rate-limit symbol exists in `crates/net/src`;
    wave9 L5 (Low) — serial arithmetic cannot represent jumps of
    `>= 2^31` ticks (`crates/net/src/snapshot.rs:304-322`, jump ignored
    `:307-309`) and `latest`/`oldest_tick` still expose raw ticks
    (`:350-362`, documented only); no production `BaselineHistory` caller
    exists in-tree (export `crates/net/src/lib.rs:37` and tests only);
    `qa-net3.md` F2–F4/F5–F9, the sequence-latch extraction path
    (`crates/net/src/transport.rs:294` `queue`), security-net lows and
    fuzz targets (no `fuzz/` tree in the repo) remain untraced re-audits.
13. **Script-VM v2 lows / spec decisions — PARTIAL (HEADLINE DONE)**:
    VM2-01–VM2-05 closed by `9f982ad` (pre-sync) and W1/W2 by `63f11c9`
    (item 6). Remaining lows VM2-06/09–14 are documented spec decisions
    whose semantics `63f11c9` (the only `script.rs` touch in
    `dd03c84..HEAD`) did not change: no program fingerprint (VM2-12,
    `crates/gameplay/src/script.rs:1262`), `WaitUntil` on an unknown key
    waits indefinitely by design (VM2-10, `:29-31`), decode-dependent
    instruction counting (VM2-11, `:1457-1460`), native return-value
    overflow after side effects (VM2-06, `:1971`), boundaries stopping
    at the first invalid byte (VM2-09, `:2229`). Decide or amend each;
    do not treat VM2-01–VM2-05 as open. W3 is item 6.
14. **RAGE reader + GTA assembly residuals — PARTIAL**: VFS ADS/alias
   rejection landed in `234318e` (`crates/asset/src/vfs.rs:216-239`, test
   `:461`); JSON f32 narrowing in `07395b1` (`crates/asset/src/json.rs:96-103`);
   either-arena shader-group/LOD pointers in `a00e631`
   (`crates/asset/src/rage.rs:227-229`). Remaining wave9 M7 (Medium):
   `bounded_entry_count` bounds iterations, not output memory
   (`crates/asset/src/rsc7.rs:853-856`); `parse_lod_tier` (`:884-894`)
   re-parses every duplicate geometry pointer and `parse_geometry`
   copies per geometry (`:934-946`, `to_vec`) with no dedup or output
   budget, so a small input can amplify to multi-GiB of retained copies;
   wave9 L4 (Low): `to_indices` widest-fit heuristic (`:539-553`) still
   misreads a padded u16 buffer whose length reaches `4 * count` as u32.
   `rsc7.rs`/`gta.rs` are untouched in `dd03c84..HEAD`; re-audit
   `qa-rage-reader2.md` F4–F14 and `qa-gta-assembly.md` remainder.
15. **PRUNED — RESOLVED** (asset pipeline QA remainder): ped findings
    #5–#10 and ptfx #3/#4 verified fixed at HEAD (`73cec61`, `2177434`;
    mirror defect item 3 in `32b5da8`); see Done.
16. **Prologue water residuals — PARTIAL**: wave8 L10 fixed by `ed634db`
    (single upload/mipmap/restore path `prologue/src/assets.rs:1555-1588`,
    accurate call-site comment `prologue/src/render.rs:836-841`) and f64
    wave extents by `321595b` (`crates/world/src/water.rs:104-160`,
    `surface_height` `:154`). Remaining: re-audit `qa-prologue-water.md`
    F3–F5, F7–F14 and `qa-prologue-water2.md` R3–R7 against
    `0ddbd84`/`605ad3f`/`321595b`/`ed634db` — not traced line-by-line in
    this audit (the prologue water surface logic itself is untouched in
    `dd03c84..HEAD` except the texture-upload block above).
17. **Animation state machine + ped animator — PARTIAL**: persisted
    per-layer machines landed in `f3f1bf2` (`prologue/src/skinned.rs:1358-1359`,
    equivalence test `:3364`) and retarget ranking in `9a72912`.
    Remaining: ped-animator F14 — still no production `PedAnimator`
    caller outside `skinned.rs` itself (grep of `prologue/src` hits only
    definitions/tests there), so the layered machine still does not drive
    the shipped ped; wave-14 F5 (Low) — the recovered-humanoid gate's
    required joints contain no spine or neck
    (`prologue/src/gta_rig.rs:24-39,82-86`); the mediums/lows of
    `qa-state-machine.md`/`qa-ped-animator.md`/`qa-animation.md` remain
    untraced re-audits.
18. **PRUNED — RESOLVED** (vehicle v2 QA2-V01–V10): implicit wheel-spin
    solve, brake-to-stop pin and per-item regression sections verified
    at HEAD in `211a54a`; see Done.
19. **Prologue camera residuals — PARTIAL**: render-camera L1/L2 fixed by
    `49e1e09` (zero-viewport aspect fallback
    `crates/render/src/camera.rs:24-29`, unprojection guards `:200-212`);
    `TimeOfDay::total_seconds` fixed by `dd78952`
    (`crates/world/src/environment.rs:88-103`); production mission rails
    landed in `b92e1ac`. Remaining: wave6 F5 (Low) — the orbit escape
    distance is still not rechecked after the `+1e-4`/`max(min_distance)`
    adjustment (`crates/world/src/camera.rs:263`; the containment walk
    probes only `containing_exit`, `:235-248`; file untouched in range);
    wave-14 F6 (Low) — scripted-camera release still hard-cuts via
    `stop_rail` (`prologue/src/mission.rs:1911-1916`,
    `prologue/src/camera.rs:617-625`) instead of fading out; `qa-camera.md`
    C09–C18 lows untraced.
20. **Master-bus + audio residuals — PARTIAL**: pan/channel clamps
    (`5b39f22`), WAV/reverb validation (`c69ac04`) and listener/sound
    bounds (`fe50e70`) landed. Remaining wave3-core F9 (Low): the
    `u32` sound/voice/zone id counters still wrap by plain increment
    (`crates/audio/src/audio_system.rs:183-189,371-376,834-843` — no
    saturating/checked step); wave5-prologue L-09 (Low, latent): a paused
    radio bed still spawns a second voice on `start_radio`
    (`prologue/src/audio.rs:988-999` checks `is_sound_playing`, and a
    paused voice is not playing — `audio_system.rs:651-661`); `audio_system.rs`
    and prologue `audio.rs` are untouched in `dd03c84..HEAD`. Re-audit
    `qa-master-bus.md` F5–F10 and `qa-audio-v2.md` lows untraced.
21. **Mission/weapons residuals — PARTIAL**: wave-11 M1–M3 fixed by
    `3ed0362` (persisted owned pickups; ammo-only pickups neither switch
    nor cancel reloads — `prologue/src/mission.rs:1803-1842`, test
    `:3329`) and contract edges by `c06b705`. Remaining wave-11 L1 (Low):
    Q-cycle still uses the non-cancelling switch (`mission.rs:1769-1774`,
    `next_weapon`) while 1/2/3 cancel (`:1760-1761`), and both hotkey
    results are still discarded (`prologue/src/app.rs:1093-1098`).
    Re-audit `qa-mission-weapons.md` F1/F3–F13, `qa-weapons.md` W06–W11
    and `qa-prologue-v2.md` F1–F6 against HEAD — untraced in this audit.
22. **Foundations/math-platform/world-physics residuals — PARTIAL**:
    wave9 H1 fixed (`53a5f37`/`bade86b`: `get_symbol` is now `unsafe` with
    a documented contract, `crates/platform/src/library.rs:55-69`);
    wave9 M2/L6 largely fixed by `55716eb` (per-thread cursor-hide owner
    `crates/platform/src/window.rs:384-388`, Drop balancing/releasing
    `:1417-1435`, capture-guarded clip release `:1155-1165`); wave3-core
    F3 id-exhaustion panics are now documented and pinned
    (`crates/core/src/scene.rs:138-146`, `resource.rs:50-54`,
    `event.rs:45-55`). Remaining wave9 M1 (Medium): `NativeWindow` is
    still `unsafe impl Send + Sync` (`window.rs:393-394`) over per-window
    capture/clip bools (`:380-383`) — one window's clip release still
    calls `ClipCursor(null)` unconditionally (`:1163`) once its own flag
    is set, so a stale window can unclip a newer window's clip. The rest
    (`qa-math-platform2.md` F3–F15, `qa-world-physics-v2.md` V2-03+,
    `qa-foundations.md` L1–L9, performance also-rans) is untraced despite
    the `321595b`/`f5608c3`/`b625d17`/`f1598d4`/`9567bf7`/`d5513d3`/
    `cc4d09a`/`d4b6d2a` touches.
23. **Render residuals beyond the CSM/TAA/post waves — PARTIAL**:
    wave6 F2 + wave10 S1 fixed by `686ed19` (term-scaled edge tolerance,
    `crates/render/src/deferred.rs:2347-2396` and
    `crates/render/src/rasterizer.rs:1460-1477,1217-1219`); wave10 B1/B2
    fixed by `c543f6b` (1% exclusion bound `src/bin/benchmark.rs:1844-1868`,
    candidate-only probing `:1647-1650,1805`, tests `:3502-3517`); wave15
    F1 tangent handedness fixed by `fb4a23d`. Remaining wave9 M3 (Medium):
    light sanitizers are builder-only — `Light` fields are still pub
    (`crates/render/src/light.rs:49-63`) and no consumer re-sanitizes
    (the only consumer-side sanitizer found is shadow direction,
    `crates/render/src/shadow_map.rs:549,704`); M4 (Medium): GLSL bone
    index still converts to `int` before clamping
    (`crates/render/src/pbr_pipeline.rs:71-74`); M5 (Medium):
    `non_negative` still passes `+inf` through (`pbr_pipeline.rs:180-182`);
    wave8 L7/L8 — `detail_scale`/`wrinkle_strength` are still never
    authored from assets (defaults `crates/render/src/gpu_deferred.rs:892-893`,
    hardcoded `prologue/src/render.rs:801-802`) and the GPU setters are
    raw (`gpu_deferred.rs:2305-2307`; the prologue sanitizes at its own
    boundary, `prologue/src/render.rs:1746-1755`, but direct
    `GpuDeferred` users are unguarded). `qa-soft-deferred.md`,
    `qa-taa.md` and `qa-render-final.md` leftovers remain untraced.
24. **Terrain-integration residuals — PARTIAL**: wave6 F6 (the
    `cell_covered` unchecked `ix + 1`/`iz + 1`) fixed by `1532317`
    (`prologue/src/level.rs:440-448` saturating adds, `grid_valid`
    `:404-408`, checked `sample_covered` `:391-393`). Remaining:
    `qa-terrain-integration.md` F6 `raycast_level` distance units, F7 LOS
    fingerprint staleness, F8 half-cell marching, F9–F14 lows — untraced
    (`level.rs` has only the 10-line cover fix in `dd03c84..HEAD`).
25. **Input/rebinding residuals — PARTIAL**: wave7 F4 fixed by `5644046`
    (`merge_gamepad` sanitizes `look_dt` and pre-poisoned look fields,
    `prologue/src/input.rs:100-132`, test `:444`). Remaining wave7 F5
    (Low): the "sum back to exactly" wording is still bit-false for
    3/5-step frames (`prologue/src/app.rs:1487`, share split `:1496-1500`)
    and `--frames 0` still presents the splash card (`:347-352` runs
    before the budget check `:363-365`); wave4 IN-1 (Low): modifiers
    still ignore binding device scope — `modifiers_match` runs before
    any `device_matches` (`crates/input/src/input_system.rs:666` vs
    `:678,688`). Re-audit `qa-rebinding.md`/`qa-input.md` untraced.
26. **World re-audit remainders (population/navigation/RPF IO/YCD) —
    PARTIAL**: wave9 M6 fixed by `2fe28f6` (XZ-plane ranking
    `crates/asset/src/smart_streamer.rs:107-125,232-248`) and population
    spawn clearance by `dd78952`. Remaining wave9 L3 (Low): no
    incumbency/hysteresis — the keep set is still the strict top-budget
    slice (`smart_streamer.rs:252-273`), so cutoff sectors thrash.
    `navigation.rs`/`rpf.rs`/`ycd.rs` are untouched in `dd03c84..HEAD`
    (NG edge is item 8); population F11/F12/F16/F18 and the
    navigation/RPF-IO/YCD lows remain untraced re-audits.
27. **Lower queue — PARTIAL**: wave8 L9 (texture-upload failure path)
    fixed by `ed634db` (up-front dimension/length/gen guards,
    `prologue/src/assets.rs:1537-1563`). Remaining at HEAD: wave7 F6
    (Low) — CLI `=` path forms still take the value verbatim, empty
    included (`prologue/src/main.rs:98-105`), and `next_value` still
    accepts single-dash values (`:121-130`); wave7 F7 (Low) — smoke
    validation still checks finiteness only, no value ranges
    (`prologue/src/smoke.rs:62-70`); `.ycd` YCD-8–13 remainder
    (`ycd.rs` untouched in range), converter lows
    (`crates/asset/src/bin/convert_gta_xml.rs` untouched), plugin JS
    lows (`.opencode/plugins/ferge-routing/index.js` untouched),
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
