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

Reports pending review: UI data binding, facial morph tracks in clips, secure
session over a real UDP socket, vehicle anti-roll/ABS, water surface pass.

## Next (ranked)

1. Terrain and water systems in the streaming world.
2. YSC script bytecode VM and native dispatch.
3. PTFX rule decoding validated against a real effect asset.
4. GPU particle instancing and per-material wrinkle/detail maps.
5. Temporal AA and point-light cube shadows in the Prologue scene.

## Blocked or out of scope

- Full `player_zero` component set: the remaining components sit in an
  AES-encrypted RPF; only pre-extracted loose files are readable.
- Scaleform/Flash UI runtime: the engine implements a structured retained UI
  layer instead.
- RPF AES/NG decryption: needs an authorized key path.
