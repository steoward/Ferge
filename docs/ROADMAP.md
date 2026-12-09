# Ferge Roadmap

Living backlog for the engine, kept in sync with merged commits. "Done" means
implemented, tested and merged.

## Done (highlights)

- Deferred renderer: software reference + OpenGL GPU path (Prologue default),
  shadow maps (directional/spot/point), SSAO, bloom, tone mapping, FXAA, GGX
  metallic/roughness, per-material albedo/normal/surface textures, and an
  asserted GPU/software lighting parity (MAE < 0.02).
- GTA asset pipeline: RPF7 reader, RSC7 drawables/fragments/skeletons, `.ydd`
  dictionaries, `.ytd` textures (BC1/BC2/BC3/BC7), embedded material maps, and
  the GTA ped mesh bound to the recovered skeleton with retargeted Mixamo clips.
- Animation: skeletons, clips, blend trees, layered masks, additive overlays,
  two-bone IK, morph targets and visemes.
- Audio: software 3D mixer, buses, Doppler, LPF, WAV decoding, Schroeder reverb.
- Networking: snapshot/delta replication, reliable sequenced transport over
  UDP, sessions with handshake/heartbeat/replay window/key rotation, and
  production AEAD (ChaCha20-Poly1305) + X25519 behind the seam.
- Simulation: 4-wheel raycast vehicles, `handling.dat` parser, grid A*, Verlet
  cloth/rope, behavior trees, script fibers.
- Infrastructure: prioritized async asset reads, RAGE-style VFS, job system,
  settings/save/pacing/XInput, generational memory pool.

## In flight

Wave 1 (parallel agents, one owner per file): terrain/water streaming and
heightfield physics, YSC-like script VM, PTFX rule validation, wrinkle/detail
maps and particle instancing, TAA and per-light point cube shadows, facial
morph tracks in clips, higher-level UI widgets, prologue water pass, transport
congestion control, audio occlusion/reverb zones, plus four read-only reviews
and two RAGE explorers.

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

1. **Asset/RAGE reader correctness** (`crates/asset/src/rage.rs`): read the
   vertex declaration from vertex-buffer+0x30, nibble indexed by semantic bit,
   real GTAV1 flags 0x405F, one 48-byte shader entry per LOD pointer, skeleton
   scale at +0x10; extend `tests/rage_real_assets.rs` (blend sums, unit
   normal/tangent). Evidence: `docs/re/format-gaps.md`.
2. **RPF-resident resource decoding** (`rpf.rs`): decode resource entries via
   TOC sys/gfx flags and inflate from entry+16; validate against a loose file.
   OPEN archives only (AES/NG blocked).
3. **Wire terrain/water/heightfield into the Prologue**: `level.rs` exterior
   ground via `Heightfield`/`TerrainChunk`, capsule/vehicle ground queries, and
   `render.rs` water surface fed by `WaterBody`/`ShoreZone` (libraries exist).
4. **Wire the script VM into one mission beat**: `ScriptManager::spawn_vm`
   bytecode with natives bridged to Mission state (synthetic subset; real YSC
   is blocked by the packed GTA5.exe `.text`).
5. **Wire audio occlusion/reverb zones into the Prologue** (`prologue/src/audio.rs`
   + positions): occlusion from rate-limited collision raycasts, bank-interior
   reverb zone, looping radio voice.
6. **Enable TAA end-to-end**: `video.taa` setting, menu toggle, call
   `set_taa_enabled` in the Prologue render path (TAA exists in gpu_deferred).
7. **GPU wrinkle/detail maps end-to-end**: `GpuMaterial` detail/wrinkle
   textures, `PedMaterial` extra maps, embedded `head_wrinkle_*`/`_n`
   classification in the Prologue.
8. **`.ycd` vehicle-clip header parser** (new `crates/asset/src/ycd.rs`):
   dictionary root, hashed entries, clip/hierarchy/chunk headers validated on
   the 12 readable vehicle clips (per-frame packing stays unknown).
9. **Minimal 2-peer multiplayer in the Prologue** (after net hardening):
   host/join, ped position/yaw + vehicle occupancy over the session table.
10. **Parity harness hardening** (`src/bin/benchmark.rs`): assert coverage,
    max-diff/p95, edge MAE and cube-depth tolerance; fail loudly when a GPU run
    has no GL context; keep MAE < 0.02 (`docs/reviews/render-parity.md`).
11. **Docs residuals**: `docs/review` items still open (see
    `docs/reviews/clean-room.md`), including extraction-tool headers and
    `docs/render_frame.bmp` provenance.

## Blocked or out of scope

- Full `player_zero` component set: the remaining components sit in an
  AES-encrypted RPF; only pre-extracted loose files are readable.
- Scaleform/Flash UI runtime: the engine implements a structured retained UI
  layer instead.
- RPF AES/NG decryption: needs an authorized key path.
