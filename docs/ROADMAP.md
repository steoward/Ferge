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
  `1b0b1df`).
- GTA asset pipeline: RPF7 reader, RSC7 drawables/fragments/skeletons, `.ydd`
  dictionaries, `.ytd` textures (BC1/BC2/BC3/BC7), embedded material maps, and
  the GTA ped mesh bound to the recovered skeleton with retargeted Mixamo clips.
- Asset PTFX/ped assembly + RAGE reader: structured PTFX rule decoding and
  complete ped assembly with material bindings (`419974e`), PTFX window
  bounding/curve dedup and ped atlas/part fixes (`73cec61`), vertex declarations
  from the vertex buffer, semantic-bit channels, single shader entry per LOD,
  bone scale, decompression cap (`4776588`).
- Animation: skeletons, clips, blend trees, layered masks, additive overlays,
  two-bone IK, morph targets and visemes; facial morph/viseme tracks with
  allocation-free sampling (`ffc87cd`), mask/NaN/duplicate-key/factor-clamp
  fixes (`5873037`).
- Audio: software 3D mixer, buses, Doppler, LPF, WAV decoding, Schroeder reverb;
  occlusion, reverb zones and audibility voice stealing (`9bb46f7`), plus
  non-finite/filter/stealing/doppler/zone hardening (`8729e40`, `d74fe2d`).
- Networking: snapshot/delta replication, reliable sequenced transport over
  UDP, sessions with handshake/heartbeat/replay window/key rotation, production
  AEAD (ChaCha20-Poly1305) + X25519 behind the seam; AIMD congestion control
  with SACK fast retransmit and pacing, incl. the empty-shared-secret
  handshake fail-open fix (`d459d81`); protocol hardening — state gating,
  bounded queues, exact parsing, atomic deltas, proactive rekey (`c9c5426`);
  pending-expiry latch, seal-time rekey reservation, exact queue bounds and
  fallible encoders (`2361dc1`).
- Input hardening: edge detection, accumulated mouse delta, cross-device
  bindings, radial dead zone, focus loss, axis cancellation (`57828b0`), plus
  post-update edges/wheel, analog bindings, modifiers, full focus loss, device
  scoping and the public feed API (`5688c3a`).
- World terrain/water/heightfield: terrain streaming, water bodies and
  heightfield collision, with the spatial-hash broadphase wired into
  `PhysicsWorld` (`673b29c`).
- Script VM: YSC-like bytecode VM with native dispatch and fiber integration
  (`ca5e0b7`); v2 call frames, wait opcodes, budget rollback/resume and
  snapshots (`6adc09d`).
- Simulation: 4-wheel raycast vehicles, `handling.dat` parser, anti-roll bars,
  ABS, traction control, weight transfer and tire slip curve (`2027c33`), grid
  A*, Verlet cloth/rope, behavior trees, script fibers.
- Memory/core/ECS fixes: pool ABA, allocator UB, event/scene deadlocks, entity
  generation reuse, health bounds (`2ed9523`).
- Math/platform additions: matrix inverse, euler conversion, vector ops;
  atomic writes, stopwatch, `parallel_for` deadlock fix (`ee7b138`).
- Prologue integration: water surface pass, vehicle light/wheel visuals and
  deferred material parity (`fcbbba9`); audio occlusion, bank reverb zone and
  radio wiring (`f0f3be8`); retained-UI widgets (tweens, scroll lists,
  tooltips, data binding, focus trees, cached HUD layout) (`8dbbe24`); spatial
  collider index, LOS memoisation, single-pass capsule resolution (`71ab6ee`);
  terrain/water/heightfield/script-VM/audio integration asserted in the engine
  binary showcase (`01f586a`); TAA `video.taa` setting, video settings page and
  cached pause screen (`3068e96`); script-VM-driven police arrival beat with a
  native bridge into Mission state (`f3247b2`).
- Infrastructure: prioritized async asset reads, RAGE-style VFS, job system,
  settings/save/pacing/XInput, generational memory pool.

## In flight

Current wave (parallel agents, one owner per file):

- **Render residual QA fixes** — `qa-render-final.md` F1–F15 (shadow-owner
  search vs the 4-light cap, TAA resize/history gaps, spot-FOV clamp, GL-state
  and PCF residuals).
- **Parity harness asserts** — coverage, max-diff/p95, edge-MAE and cube-depth
  asserts, and a loud failure when a requested GPU run has no GL context, in
  `src/bin/benchmark.rs` (`docs/reviews/render-parity.md` 1.1–1.4).
- **RPF resource decoding** — decode resource entries via TOC sys/gfx flags and
  inflate from entry+16; OPEN archives only (AES/NG blocked).
- **Vehicle QA fixes** — `qa-vehicle.md` V01–V15 (standstill braking, slip/wheel
  semantics, speed-independent drive force, non-finite configs, weight
  transfer, ABS/TC engagement).
- **Foundations QA fixes** — `qa-foundations.md` (concurrent `Scene` mutation,
  allocator `dealloc` trust, `EventBus`/`World` panic handling, non-finite
  `Health`), `qa-math-platform.md` (`parallel_for` saturation/spawned-thread/
  panic hangs, matrix/euler edges) and `qa-world-physics.md` (infinite planes,
  heightfield/streaming) across core/math/platform/world/physics.
- **Network auth design** — authentication threat model (signed/pinned identity
  + transcript binding vs opportunistic encryption) and pre-crypto HELLO
  rate-limiting.
- **Prologue QA review** — read-only adversarial pass over the Prologue wiring
  (`app`/`mission`/`render`/`menu`).

## Session baseline (2026-12-09)

- Baseline at `c6b4afc` (wave-1 start), docs commit `243f812`;
  `cargo test --workspace` = **502 passing tests on this machine (501 tracked,
  plus the local gitignored gta_extract test)**
  (2 ignored: GPU smoke); `cargo clippy --workspace --all-targets -- -D warnings`
  clean. README updated from the stale 469/372 counts.
- Model resolution in this environment: `opencode/muse-ember-1.1-free` and
  `opencode/subq-savant-1.4-free` are the variants available on the opencode
  provider. The paid `opencode/muse-ember-1.1` is not used; Savant for builders,
  Muse Ember for reviewers/explorers.

## Next (ranked)

1. **Script-VM v2 residuals** (`docs/reviews/qa-vm-v2.md`): VM2-01 (High) —
   snapshot after a wait loses the pending wait; `restore_snapshot` boundary/
   frame/counter validation (VM2-02/07/08); exact int/float comparison beyond
   2^53 (VM2-03); `run_with_budget(0)` wait destruction (VM2-04); `argc` frame
   expansion (VM2-05). Lows VM2-06/09–14 are explicit spec decisions.
2. **Network authentication implementation** (after the in-flight design):
   signed/pinned identity + transcript binding, authenticated transport
   control/data, stateless HELLO cookie/rate-limit (`docs/reviews/security-net.md`
   #2–#5), plus the lower security items (#12 sequence wrap, #13 zeroization,
   #14 fallible crypto wrappers, fuzz targets).
3. **`.ycd` vehicle-clip header parser** (new `crates/asset/src/ycd.rs`):
   dictionary root, hashed entries, clip/hierarchy/chunk headers validated on
   the 12 readable vehicle clips (per-frame packing stays unknown).
   Evidence: `docs/re/format-gaps.md` §1.
4. **GPU wrinkle/detail maps end-to-end**: `GpuMaterial` detail/wrinkle
   textures, `PedMaterial` extra maps, embedded wrinkle/normal classification
   in the Prologue (software path landed in `0c29a45`; no wrinkle path in the
   GPU deferred pass yet).
5. **Minimal 2-peer multiplayer in the Prologue** (after net auth): host/join,
   ped position/yaw + vehicle occupancy over the session table.
6. **Audio AV2 residual lows** (`docs/reviews/qa-audio-v2.md`): `LowPass` panic
   when `nyquist < 5` (AV2-1), doppler NaN from overflow (AV2-3), `channels=0`
   admission (AV2-8), partial trailing chunk (AV2-10), raw-field/direction/
   `sample_at` edges (AV2-11/13/14); release-note the intentional pitch and
   1 m-reference changes (AV2-4/5). (AV2-2/6/9 landed in `d74fe2d`.)
7. **Animation/asset QA remainder** beyond `5873037`/`73cec61`: animation lows
   F9–F13 (public keys/clip fields bypass invariants, viseme presence, cubic
   tangent endpoints, empty scale track) and the unaddressed `qa-asset.md`
   findings (PTFX-3/5, PED-3/4/5).
8. **Input residuals** after `5688c3a` (`docs/reviews/qa-input.md`): endpoint-only
   sampling drops sub-frame taps (F5), unsanitised/unprimed mouse setters (F7),
   binding lifecycle edges (F8), pub-field bypass (F9).
9. **Render residuals beyond the in-flight wave**: GL state save/restore
   contract (`render-parity.md` 2.2–2.4, `qa-render-final.md` F12), unified
   PCF/bias/normal-offset (3.3, F5/F13), cascade API implement-or-remove (3.4),
   pipeline recreation on resize (5.2, F2), surfaced uniform-location failures
   (4.2).
10. **Vehicle QA lows** beyond the in-flight wave (`qa-vehicle.md` V11–V15):
    damper spikes on discontinuities, friction ellipse, grip-curve shape,
    `handling_data`/Prologue integration mismatches, load-conservation edges.
11. **Foundations/performance residuals** beyond the in-flight wave:
    `qa-world-physics.md` QA-17–22 (tunnelling/friction/`dt`, border normals,
    non-finite inputs), `qa-foundations.md` L1–L9 semantics,
    `qa-math-platform.md` F13–F19 lows, and `performance.md` also-rans
    (streaming rebuild/sort, `*_into` sampling APIs, cloth collision).
12. **Docs residuals**: `docs/render_frame.bmp` provenance note and
    extraction-tool headers (`docs/reviews/clean-room.md` RISK-3), plus any
    doc drift remaining after `eb0610f`/`05da115`.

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
  mapping) and hash-map buckets: undecoded; the 12 single-clip vehicle files
  in the OPEN `vehicles.rpf` are the readable ceiling (`docs/re/format-gaps.md`
  §1.7).
- Scaleform/Flash UI runtime: the engine implements a structured retained UI
  layer instead.
- RPF AES/NG decryption: needs an authorized key path (detection only today).
