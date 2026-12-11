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
  VFS/model/loader/texture hardening (`eb95f91` — see the Mixamo GLB
  rejection in Next item 1), GTA XML converter bounding/validation with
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

## In flight

Uncommitted work in the tree at this sync (verified with `git status --short`
and `git diff --stat` at HEAD `8285ef5`, 2026-12-11; the tree churned
during the sync — at sync start only `app.rs`/`mission.rs` were modified):

- **Modified, not merged** — other owners': `crates/net/src/auth.rs`,
  `crates/net/src/session.rs`, `crates/render/src/gpu_deferred.rs`,
  `crates/world/src/camera.rs`, `prologue/src/app.rs`,
  `prologue/src/geom.rs`, `prologue/src/level.rs` and
  `prologue/src/mission.rs`, plus this sync's own `docs/ROADMAP.md`.
  Their diffs belong to their owners; nothing here is claimed as merged,
  and HEAD-based line evidence in Next is unaffected by the churn. The files
  listed at the previous sync (`gta.rs`, `ptfx.rs`, `handling.rs`,
  `script.rs`, `docs/agent-dispatch.md`, `prologue/src/render.rs`) are no
  longer modified-uncommitted: their work landed in the wave above
  (e.g. `a344530`, `6ab91df`/`12a17d9`, `211a54a`, `9f982ad`, `4e12fd2`,
  `605ad3f`).
- **Untracked (reports and design only)** — `docs/design/`,
  `docs/reviews/backlog-consolidated.md`, `docs/reviews/doc-drift.md` and
  33 untracked `docs/reviews/qa-*.md` reports (the previous 27 plus
  `qa-wave1-merges`, `qa-wave2-merges`, `qa-wave3-core`,
  `qa-wave3-render-asset`, `qa-wave4-merges`, `qa-wave5-core` and
  `qa-wave5-prologue`, the last appearing during this sync). The
  routing plugin is no longer untracked — `.opencode/` landed in
  `4e12fd2` — but a clean clone still does not carry the design/QA files
  until their owners commit them.

## Session baseline (2026-12-11)

- HEAD `8285ef5` (`fix(net): reject non-minimal varint encodings at the
  reader`); `git log --oneline 8cfc977..HEAD` is the 39-commit range
  reconciled above. Previous roadmap sync `3957221` (at `8cfc977`); the
  1856-test baseline was recorded by `19d622c`. The tree can be dirty
  during the wave (see In flight above).
- Last measured full suite: **1856 passing, 0 failed, 8 ignored** at
  `556d0ed` (`cargo test --workspace --no-fail-fast`, 52 test binaries;
  includes the local gitignored `gta_extract` test) — this remains the
  last *measured full-suite* count, and no newer full-suite passing count
  is claimed at `8285ef5`. This sync ran no full suite, and `#[test]`
  attribute counts are not passing counts. The 1295 count at `69ac385`
  is superseded.
- Latest full run not green: the latest full run reported to this sync
  had 2 failing targets — (1) a skinned GLB asset rejection under repair
  (Next item 1: `eb95f91`'s buffer-layout validator refuses the Mixamo
  animation GLBs in the local tree), and (2) `prologue_scan`, now fixed
  by `00d419b` (NG archives report encryption and are skipped in the
  scan). No run hash or newer passing count for that full run is claimed
  here, and no newer full-suite count is claimed.
- Model variants (2026-12-09 session note, environment state only): the
  session then used `opencode/muse-ember-1.1-free` /
  `opencode/subq-savant-1.4-free`. The routing plugin is now tracked
  (`.opencode/plugins/ferge-routing/`, `4e12fd2`), but no tracked
  OpenCode config in this repo verifies current model availability; do
  not treat this as a repo fact.

## Next (ranked)

Re-audited 2026-12-11 against HEAD `8285ef5`
(`git log --oneline 8cfc977..HEAD`, 39 commits), `backlog-consolidated.md`
(snapshot at `556d0ed`) and the newest QA wave reports
(`qa-wave1-merges.md`, `qa-wave2-merges.md`, `qa-wave3-core.md`,
`qa-wave3-render-asset.md`, `qa-wave4-merges.md`, `qa-wave5-core.md`,
`qa-wave5-prologue.md`).
Headlines merged since the last sync are out of Next and in Done:
async-streamer liveness (`640c795`), software post-stack parity headline
(`96558ca`), VM wait retention / exact compares / snapshot validation
headline (`9f982ad`), vehicle-v2 drive headline (`211a54a`), prologue
water R1/R2 headline (`605ad3f`), persistable TOFU headline (`8fd3f5b`),
input chord false-positive (`36f5576`, after `a2d57a3`), checkpoint-stat
leak and camera-recoil re-base (`33fba0f`), rasterizer overflow
(`55f559e`), RPF resync/backslash edges (`eff3218`), stopped-rail drop
(`668bcf9`) and HUD star clipping in `hud.rs` (`8cc115c`). Only the named
remainders below are still queued — do not treat the original QA
severities as untouched. Newly found unmapped High/Medium items from the
wave QA reports lead the list (items 1–8); older High residuals
(inventory, HUD wiring at HEAD) follow at items 9–10.

1. **Skinned GLB regression (High, wave3-render-asset H1)** — `eb95f91`'s
   buffer-layout validation rejects every Mixamo animation GLB in the
   local tree: declared `buffers[0].byteLength` (1,892,964) is shorter
   than the BIN chunk (1,977,764) that bufferViews 50–103 actually span,
   so `load_glb` fails at parse time — `crates/asset/src/loader.rs:164`
   (call), `:456-488` (`validate_buffer_layout`, `end > buffer.byte_length`
   at `:479`; still present at HEAD). This is the skinned-GLB failing
   target in the latest full run (see Session baseline). Fix in the
   loader: validate buffer 0 against `max(declared, binary.len())`, not
   the declared length alone, with a short-declared-length regression
   fixture. (Related Medium: item 5, byteStride.)
2. **Net TOFU race + pin-drop + identity residual (High wave5 F1; Medium
   F3; carried NET-AUTH-F1)** (`qa-wave5-core.md`): the persistable
   shared TOFU headline landed in `8fd3f5b`, but pin check and store are
   not atomic — two concurrent first-use sessions sharing the `Arc`
   store can both pass `check` with different server keys, the second
   `store()` silently no-ops, and that session still proceeds established
   with the unpinned key (`crates/net/src/auth.rs:206-220`,
   `crates/net/src/session.rs:692-698,726-729`; fix: atomic
   `pin_if_absent` failing with `PinnedKeyMismatch`). The platform INI
   layer also drops some corrupt pins instead of preserving them for the
   net layer — over-255-char, `;`/`#`-truncated and control-char pins
   downgrade to first-use trust (`crates/platform/src/settings.rs:300,413-429,456-493,96-101`):
   preserve presence with a rejected sentinel. Still carried from the
   backlog Top 20 with no wave fix claimed here: NET-AUTH-F1, no
   production Ed25519 identity (`crates/net/src/auth.rs:19-22` at HEAD
   states this known gap; the backlog snapshot cited `auth.rs:247,285`,
   `crypto.rs:27-31` in
   `backlog-consolidated.md`); plus wave5 L6 (Low, reportable-HELLO blind
   spot at session id 0 / table admission, `session.rs:1175-1208`).
3. **PTFX anchored-curve mirror defect (Medium, wave3-render-asset M1)**:
   `12a17d9` fixed the wave2 demotion (`6ab91df`) false positive, but the
   start-order rule (`crates/asset/src/ptfx.rs:846-859` `scalar_run_demotes`,
   used `:942`, phase break `:951-953`) now lets a false Vec3 curve that
   starts one float before a genuine scalar run swallow that run
   (scalar filtering `:423-428`). Score by scalar coverage / keep
   searching the phase instead of a start-order veto; add the
   shifted-layout fixture from the wave3 report.
4. **GL state restore incomplete (Medium, wave3-render-asset M2; Low L8)**:
   `72f1b65`'s guard saves only `GL_CULL_FACE` + VAO
   (`crates/render/src/gpu_deferred.rs:2081-2094`) while the frame clobbers
   FBO/viewport/program/blend/depth/clear state (`:2100-2473`), and
   `ensure_cascade_targets` binds/leaves state *before* the guard
   (`:2057-2059`, called `:2713`, binds `:2736,2761,2776`). The old
   RENDER-FINAL F12 cull leak is therefore only partly closed — move
   cascade setup inside the guard, capture/restore draw+read FBO,
   viewport, program and active unit (or document the leaked final
   state as contract). L8: `with_depth_readback` restores only on the
   happy path and `read_point_shadow_face(face)` is unchecked
   (`:5288-5319`, `:2960`).
5. **glTF byteStride blindness + texture rect overflow (Medium,
   wave3-render-asset M4/M3)**: the loader validator and
   `accessor_bytes` ignore `bufferView.byteStride`, so interleaved
   accessors are under-checked and misread as contiguous
   (`crates/asset/src/loader.rs:491-526,581-594`); and `eb95f91`'s checked
   arithmetic missed `fill_rect`/`blend_rect` ends and the BMP-export
   index, which still overflow `u32` on hostile dims
   (`crates/asset/src/texture.rs:127-146,263`, reached via `draw_text`
   `:184-190`). Fix with strided-footprint validation / deinterleave-or-
   reject, and `saturating_add`/`usize` rect and index math.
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
8. **NG archive plaintext edge (Medium, wave5 F2)**: real NG archives
   now correctly report encryption (`00d419b`, `prologue_scan` passes on
   the local install), but a crafted NG archive whose ciphertext root
   word equals the directory ident `0x7FFFFF00`, or with
   `entry_count=0`, still parses `Ok` and exposes fabricated entries via
   the listing APIs — the encryption branch sits inside the
   not-a-directory / non-empty checks (`crates/asset/src/rpf.rs:367,421,476-487,563-592,600-624`).
   Fix: return `UnsupportedEncryption` immediately after the header read
   when `!encryption.is_unencrypted()`, before TOC parse.
9. **Weapon inventory residual (High INVENTORY-F1 residual; Medium F2/F9)**
   (`qa-inventory.md`): partly mitigated by `f1f3552` (release clears a
   buffered press; `sync_trigger` added at `prologue/src/weapons.rs:602`), but
   rechecked at HEAD `8285ef5`: `switch_to_inner` (`weapons.rs:850` onward)
   still contains no outgoing/incoming trigger resync, no commit in
   `8cfc977..HEAD` touches `weapons.rs`, and `git grep Inventory HEAD --
   prologue/src/mission.rs prologue/src/app.rs` is empty — holstered fire
   debt (F2), zero-grant pickups (F3) remain, and `Inventory` is still not
   wired into the mission — single `Weapon` at `mission.rs:157`
   (INVENTORY-F9). (cf. `cancel_reload` at `weapons.rs:476-482`.)
10. **HUD extras residual (High HUD-F01/F-06 residual)** (`qa-hud.md`):
    core wiring landed in `aee0af8` and exact star clipping / one finite
    policy landed in `hud.rs` in `8cc115c`, but at HEAD `8285ef5` the
    production feed is still the old shape: minimap blips hard-wired
    empty (`prologue/src/app.rs:866` `blips: &[]`), `wanted_exact` cast
    from the integer mission wanted (`app.rs:1165`
    `mission.wanted as f32`) so fractional stars stay unreachable from
    the mission, and hit markers carry no headshot flag (feed site in
    `app.rs`, formerly `:1177-1184`). The modified-uncommitted `app.rs`
    diff (In flight) is not claimed here. Re-audit `qa-hud.md`
    F-06/F-09–F-19 against `aee0af8`/`76df370`/`8cc115c`, plus wave2 F8
    (Low: HUD animations ageing during pause / dt consumed on undrawn
    frames, `app.rs:479,505,770-778`, `hud.rs:1276-1278,1312-1315` at
    that review); plus wave5-prologue M-01 (Medium: the `8cc115c` claim
    "a steady HUD allocates nothing per frame" (`prologue/src/hud.rs:3-7`)
    is false at the command layer — retained text still clones per
    layout (`prologue/src/ui.rs:605-610,891-896,903-911,2583-2590`;
    panel paths `hud.rs:1302-1316,1355-1365`) — and its L-01–L-03
    finite-policy/allocation Lows (`hud.rs:570-572,983-984,1073-1074,1294-1300,1724-1742,1868-1877`).
11. **CSM residuals — RESYNCED** (headline CSM-1–CSM-4 addressed by
    `4ae81cc`, `888aab1`, `556d0ed`, further advanced by orthographic
    cascade fitting / finite slice math (`a797657`) and the multi-cascade
    mirror (`72f1b65`); no CSM item remains in the
    `backlog-consolidated.md` Top 20 at `556d0ed`) (`docs/reviews/qa-csm.md`,
   on `7fd052a`/`585eaae`/`a386bf4`).
   Remaining: re-audit CSM-5 bias margin, CSM-6 uniform-audit gap, CSM-7
   uncapped cascade counts and lows CSM-8–17 against `4ae81cc`/`888aab1`/
   `556d0ed`/`a797657`/`72f1b65`; only items still reproduced in merged
   HEAD stay queued. The GL caller-state half is item 4 above.
12. **Network round-3 / security-net residuals beyond item 2 — PARTLY
    RESYNCED** (zombie-session HELLO fix `52873b8`, authenticated
    handshake v2 `5aad55e`, fail-closed sequence/crypto hardening
    `b886f03`, sequence latch only when a payload needs a sequence
    `3d6a0a0`, non-minimal varint rejection `8285ef5`; the TOFU-persistence
    and Ed25519-identity headlines are item 2 above).
   Done above: transcript binding / identity signatures (auth v2), the
   `qa-net3.md` F1 zombie HELLOs, persistable shared TOFU (`8fd3f5b`).
   Remaining: stateless HELLO cookie/rate-limit
   (`docs/reviews/security-net.md` #2–#5; the design note is untracked in
   `docs/design/` and superseded in part by `5aad55e`), `qa-net3.md` F2–F4
   mediums as rechecked against `52873b8`/`b886f03`/`3d6a0a0`, F5–F9
   lows, wave2 F14 / wave3-core F2 lows around the sequence latch
   (payload re-queued on latch has no extraction path; post-latch
   `queue()` error variant), and security-net lows #12 sequence wrap,
   #13 zeroization, #14 fallible crypto wrappers, fuzz targets.
13. **Script-VM v2 lows / spec decisions — HEADLINE DONE** (`9f982ad`
    retains waits across handoff (VM2-01), exact int/float comparison
    beyond 2^53 (VM2-03), `run_with_budget(0)` no-op (VM2-04), `argc`
    fault instead of frame expansion (VM2-05) and snapshot validation
    (VM2-02/07/08); wave4 verified the manager/fiber path sound, with
    the W1/W2/W3 remainders in item 6 above) (`docs/reviews/qa-vm-v2.md`).
   Remaining: re-audit lows VM2-06/09–14 (explicit spec decisions) and
   wave4 VM-W3 (item 6) against `9f982ad`; do not treat VM2-01–VM2-05
   as still open. `script.rs` hardening also landed in `9f3579b`
   (save slots / native slots / raycasts).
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
   RPF slow-path duplicate choice).
15. **Asset pipeline QA remainder — PARTLY RESYNCED** (PTFX/ped fixes in
    `2177434`; wave2 PTFX F1 addressed by `6ab91df`, its mirror defect is
    item 3 above; `gta.rs`/`ptfx.rs` are committed at HEAD — re-audit the
    `qa-asset-pipeline.md` remainder against merged HEAD)
    (`docs/reviews/qa-asset-pipeline.md`, supersedes the qa-asset
   remainder): ptfx #3–4 lows; ped #5–6, #8 mediums (index-only
   validity, orphan vertices, discarded material-only `decl` parts),
   #7, #9–10 lows. The old ptfx #1–2 mediums are superseded by wave2 F1
   (`6ab91df`/`12a17d9`) and wave3 M1 (item 3); do not treat them as
   untouched.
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
   item 7 above, not here.
17. **Animation state machine + ped animator — RESYNCED** (no commit in `8cfc977..HEAD` touches animation; headline fixes in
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
   this sync does not assert each V-item individually fixed. Prologue
   vehicle residuals found in wave4 are item 7 above.
19. **Prologue camera residuals — RESYNCED** (`668bcf9` drops a stopped rail immediately, wave2 F13; rail/NaN/look-at hardening landed
    in `c57e311`; library-only rails documented in `d4b69e6` — re-audit the
    remaining `qa-camera.md` lows, incl. C08 production callers). Source
   `qa-camera.md` (on `813cad5`). Done above: QA-C01/C03 rail termination and
   NaN boundary, C02/C04–C07 look-at/validation (`c57e311`), C08 documented
   library-only (`d4b69e6`). Remaining: C09–C18 lows plus wave5 render-camera L1/L2 (zero-width viewport poisoning the projection; unprojection non-finite input / behind-camera `w<0` edges — `crates/render/src/camera.rs:27-33,116-121,146-173`) rechecked against merged
   HEAD, plus any production rail callers if wanted; and the distinct
   `ow-world` orbit rig (not the prologue camera): wave5-prologue M-02
   (Medium — pivot starting inside a collider pulls the camera inside
   the geometry instead of to the far/exit face,
   `crates/world/src/camera.rs:376-378`, consumed `:211-218`) with
   L-04–L-07 Lows (yaw-sum overflow, vehicle-mode base capture/restore
   overwriting manual tuning, pivot-sum overflow, up-vector pop at the
   pole — `:113-124,161-181,246-265,331-338`), plus the environment
   `TimeOfDay::total_seconds` overflow Low (wave5-core L5 /
   wave5-prologue L-08, `crates/world/src/environment.rs:68-70`).
20. **Master-bus + audio residuals — RESYNCED** (`0102509` non-finite play positions, `5043b29` fresh occlusion rays / finite listener, `82ff5f6` radio-flag reconciliation landed; master-bus F1–F4 addressed by
    `bbbe58e`/`a1ff76f` and raw-field sanitisation by `cf07146`; re-audit
    `qa-master-bus.md`/`qa-audio-v2.md` lows against those). Done above:
   `qa-master-bus.md` F1–F4 (`bbbe58e`, `a1ff76f`). Remaining: re-audit
   `qa-master-bus.md` F5–F10, wave3-core F8/F9 Lows (non-finite rejection documented on only one play entry point; `u32` sound/voice/zone id counters still wrap — `crates/audio/src/audio_system.rs:183-189,371-376,807-813`) and `qa-audio-v2.md` lows AV2-1, AV2-3, AV2-8,
   AV2-10, AV2-11/13/14 against `bbbe58e`/`cf07146`; AV2-4/5 are documented
   intentional pitch/reference changes; plus wave5-prologue L-09 (Low,
   latent: a paused radio bed spawns a second voice on `start_radio`,
   `prologue/src/audio.rs:988-1009`, liveness in
   `crates/audio/src/audio_system.rs:656-660`).
21. **Mission/weapons residuals — PARTLY RESYNCED** (checkpoint weapon stats,
    trigger rebase and event drain landed in `f1f3552`, checkpoint-stat reset on load and recoil re-base after a vehicle interval landed in `33fba0f` (wave2 F3/F7); re-audit the lows
    below against it). Remaining: re-audit `qa-mission-weapons.md` F1/F3–F13
   (checkpoint/recoil/trigger/event items as affected by `f1f3552`/`33fba0f`),
   `qa-weapons.md` lows W06–W11 beyond `43179bc`, and `qa-prologue-v2.md`
   lows F1–F6 against merged HEAD.
22. **Foundations/math-platform/world-physics residuals — PARTLY RESYNCED**
    (thread-pool/Mat4 F1 fixed by `12e291d`/`e710259`; checked foundation ids `5e70b6f`, world camera-first eviction / deterministic load order `41aefc3`, physics edge-tolerance cap with substep AABB cache `64e6dd0`, save-slot/orientation hardening `9f3579b`; far-edge heightfield
    V2-01 fixed by `f3795cb` — re-audit the V2-03+ remainder against it).
   Done above: `qa-math-platform2.md` F1 pool self-join (`12e291d`), F2
   panic-safe `parallel_for`, and world-physics V2-01 (`f3795cb`). Remaining:
   re-audit `qa-math-platform2.md` F3–F15, `qa-world-physics-v2.md`
   V2-03–V2-24 (incl. V2-08/V2-11 plane broadphase/substep events, wave2 F10/F11 lows as affected by `64e6dd0`, and wave3-core F4–F7 world Lows — streaming NaN camera unloads all chunks, saturating memory accounting, terrain HashMap-order overlap picks, water `surface_height` overflow — from the
   backlog Top 20), `qa-foundations.md` L1–L9, wave3-core F3 Low (undocumented `u64` id-exhaustion panics on four public entry points), and the `performance.md`
   also-rans (streaming rebuild/sort, `*_into` sampling APIs, cloth
   collision, BMP flush) against merged HEAD.
23. **Render residuals beyond the CSM/TAA/post waves** (rasterizer overflow rejected in `55f559e` (wave2 F2); exact non-pow2 post texels in `96558ca` with wave3 L3/L4 lows — `nearest_texel` u64-overflow comment `crates/render/src/deferred.rs:2560-2570`, quarter-mip f32 taps `:2653-2664`; re-audit rasterizer items
    against `48ccce2` and panic-safe restore `a7109ce`): `qa-soft-deferred.md`
    beyond `9213033` — F2 per-fragment HashMap lookups, F7 per-vertex
    normalization drift, F8 non-finite pixels, F9 fog guard disagreement,
    F10 stale shadow maps, F11 deferred particle instancing unwired,
    F12 CPU skinned bind pose. `qa-taa.md` beyond `488be06`/`af2049b` —
    TAA-05 forward overlays bypass TAA/unjittered projection, TAA-07
    Halton/EMA bias, TAA-08 RGBA16F stall/ceiling, TAA-10 toggle dead on
    the forward path. `qa-render-final.md` leftovers F5 (fixed normal
    offset), F9/F10 (rasterizer equivalence claims), F11 (panic-safe
    restore), F12 (GL_CULL_FACE leak, partly restored by `72f1b65` — remainder item 4), F15 (dead API surface).
24. **Terrain-integration residuals** (world terrain border-normal residency landed in `41aefc3`; wave3-core F6 HashMap-order overlap Low is item 22) (`qa-terrain-integration.md` beyond
    `fd90c71`): F6 `raycast_level` distance units, F7 LOS fingerprint
    staleness (3-of-N heights), F8 half-cell marching misses thin features,
    F9–F14 lows (footprint clipping, spawn path, `GroundProbe` semantics,
    `rebuild_terrain` bounds/cost, NaN heights via pub fields).
25. **Input/rebinding residuals — RESYNCED** (sub-frame tap latching
    `596775a`, modifier-chord taps `a2d57a3` (wave2 F9) and one-shot tap
    release `36f5576` landed; wave4 verified the tap-release core sound
    and the wave3-core F1 chord false-positive is addressed by `36f5576`).
   Done above: rebinding conflict/INI merge (`a33282f`, `01d6d32`).
   Remaining: wave4 IN-1 Low (modifiers ignore binding device scope,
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
    `70e8920` before any are treated as open.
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
    "only `u_surface_map`" claim is superseded — and RAGE format notes
    reconciled with code (`9f6af84`).

## Blocked or out of scope

- GPU parity SSAO single-pixel residual: at a coplanar wall/floor corner the
  GPU and the software rasterizer shade different faces because the depth
  values differ by a few ulps of the D24 buffer (probe: three fragments at
  0.985459328 / 0.985459566 / 0.985459805). `gpu_deferred_parity`'s aggregate
  MAE passes (0.0001; the 0.02 threshold is untouched), but the stricter
  per-scene interior-max check (0.1) fails at that one pixel (0.1414 at
  (585,363); 0.1349 at (254,255) after a 1 cm scene separation), so the
  default benchmark run aborts there. Exact GPU depth interpolation cannot be
  reproduced on the CPU; the GL top-left fill rules were aligned in both
  rasterizers (`8dd98aa`, `45e3984`) without changing the outcome. **No
  threshold was relaxed.** A future fix needs GPU-normal-aware interior
  classification or a scene without coplanar contacts.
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
