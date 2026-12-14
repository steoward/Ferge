# Wave 18 — merge record

Wave 18 continued the verification-first discipline of wave 17 and added one
rule to it: **a fix is not done until a pin has been shown to fail without it.**
Where wave 17 accepted "proved already fixed at HEAD with a commit and a pinning
test", wave 18 demanded that the pin itself be falsified — and a second lane
(`rea-evidence`, read-only) re-ran the strongest pins with their production half
removed, restoring each file to its exact pre-experiment bytes, so the claim "this
pin has teeth" is itself evidence rather than an assertion.

Base commit: `547f6d4`. Everything below is in the single wave-18 commit.

## Gates

| Gate | Result |
| --- | --- |
| `cargo test --workspace --no-fail-fast -j 2` | see the commit message for the exact counts; every suite green, ignored tests pre-existing |
| `cargo clippy --workspace --all-targets -j 2 -- -D warnings` | clean |
| per-crate clippy, every touched crate | clean |
| `git diff --check` | clean |
| `#[ignore]` count | **7**, unchanged — seven `#[ignore]` attributes at HEAD and in the tree, no new one added anywhere in the wave (a plain `#[ignore` grep returns one extra hit because `prologue/tests/smoke_render.rs:4` quotes the attribute in prose) |

## What the wave found, by class

The findings that mattered were not crashes. They were, in order of how long they
would have survived unnoticed:

1. **Silent-wrong-value failures** — code that produces a legal, finite,
   plausible number that is wrong, so no assertion on finiteness catches it:
   - the G-buffer albedo under a non-finite `base_color` is **wrong but finite**
     `(0, 0, 0.25)`, because the render-target write scrubs NaN/±inf to 0 — a
     `is_finite()` assertion would have passed on the buggy code;
   - `Snow::set_intensity` stored NaN through `NaN.clamp(0,1)` and the flake
     count then truncated to zero, **silently vanishing the whole snow field**;
   - `GltfPrimitive.mode` was parsed, stored and **read nowhere**, so a strip or
     fan primitive loaded cleanly with plausible counts and drew unrelated
     corners;
   - sparse glTF accessors were decoded **as if dense**, so a sparse `POSITION`
     became a mesh collapsed onto the origin — while two module docs disagreed
     about whether that was even unsupported.
2. **One-frame-permanent failures** — a single bad frame that never heals:
   `Snow::update` never re-centres after one NaN focus because every wrap
   comparison against NaN is false, so the field drifts out of view forever;
   `Skeleton::depths` walks a malformed public hierarchy forever (a 2-cycle
   **hangs** — the verification lane had to kill a test binary at 25 s CPU).
3. **Unfalsifiable pins** — a test that cannot fail, and therefore proves nothing:
   `abs_does_not_modulate_the_handbrake` drove the handbrake with the service
   pedal at zero, where ABS is unavailable **by construction**, so it asserted
   availability and never the scaling that was still wrong (see below);
   `gpu_deferred.rs` claimed "a test pins the two together" for
   `MIN_SHADOW_NORMAL_OFFSET` and **no such test existed**.
4. **Fatal-error boundaries that should have been drops** — a datagram from
   anyone who can reach the port could end a netplay session through three
   independent paths.
5. **Documentation asserting properties the code did not have** — "0 warnings"
   while the build emitted one, "only original source code" with 11 tracked
   generated binaries, "**every** recovered structure is cross-checked" against
   the format notes' own `[unverified - inference]` rows, "a steady HUD
   allocates nothing per frame", and the roadmap's "nothing calls `PedAnimator`"
   when the shipped ped draws through it.

## Per-lane ledger

### Render — software deferred, particles, mesh, GPU mesh

- `deferred.rs`: the raw `base_color` read is now guarded (`finite_vec4_or`), and
  the pin is a **state-equality proof against a control material**, not a
  finiteness check, for the reason in class 1 above.
- `particles.rs`, four defects from one probe set: `max_particles:
  usize::MAX` (a legal config value) allocated until OOM → `MAX_PARTICLES =
  65_536`; dead entries starved every later emission because a zero-lifetime
  particle is dead on arrival and nothing forces `advance`; `Rng::range(min,
  max)` computed `min + (max-min)*t`, whose **span** is infinite for
  `(-f32::MAX, f32::MAX)` even with finite bounds, so every spawn was inf →
  convex combination plus a finiteness fallback; and integration overflow could
  reach the vertex buffer from an all-finite config → `Particle::is_drawable()`.
- `mesh.rs` / `gpu_mesh.rs`: three and four probes respectively, all already
  safe, each converted from "clean by reading" to "clean by attempt" — including
  the load-bearing detail that a `1e30` position yields a finite radius only
  because `Vec3::length` is an **f64 hypot chain** in another crate.
- `texture_streamer` determinism: 50 process launches, 0 failures, plus a code
  audit showing both order-consuming decisions normalise `HashMap` iteration
  into a unique `(distance, age, id)` key before any state changes. Settled as
  deterministic; the earlier intermittent reds were a file being rewritten under
  the observer, not a residual path.

### Render — CSM, prologue pass, camera

- CSM-16's texel-invariance assertion was **proven to have teeth** by forcing a
  partial over-cull of one contributing caster, placed after the counter
  increment so the guard chain could not intercept it: `cascade 0 differs in 64
  depth texels with culling on`.
- `gpu_deferred.rs`: `cascade_shader_floor_matches_the_software_shadow_offset`
  now pins both the constant pair **and** the literal parsed out of the generated
  GLSL, so a refactor that stops interpolating the value fails even while the
  constants agree (`left: 0.049999997, right: 0.02`).
- `prologue/src/fx.rs` + `render.rs`: five fixes — the snow NaN clamp, the
  poisoned-focus re-centring, the billboard basis reaching the vertex buffer
  unguarded (one bad camera frame poisoned a whole blended batch; `quad_basis`
  now mirrors the `ow_render::particles` contract **without** re-normalising, so
  sane output stays bit-identical and the pin asserts the 4×/6× size spans to
  prove it), non-finite flakes in `build_snow`, and `draw_screen_flash`'s
  `if alpha <= 0.002`, which is false for NaN and let a NaN alpha reach GL state
  as a full-screen flash.
- `prologue/src/camera.rs`: the obstacle clamp's comment promised "snap inward"
  while the code lerped **both** directions, so after a respawn behind a wall the
  eye spent ~10 frames inside the geometry. Pull-in-instantly/extend-slowly now,
  with a second assertion that the wall-gone case still **eases**, so the fix
  cannot become a teleport.

### Engine — animation

`ow-animation` 100 → 126 tests and five defects that no review had: a NaN middle
joint from a zero-length upper bone; `safe_normalize` returning NaN instead of
its own documented fallback (because `NaN.length_squared() < 1e-8` is false); a
`Skeleton::depths` walk that panics or hangs on a malformed public hierarchy
(production caller `BlendMask::from_subtree`); `local_to_model_quat` panicking
where `local_to_model_into` truncates; and `retarget_pose` writing a non-finite
`root_motion_scale` into the root and every child through `target_global`.

### Engine — gameplay handling

The one overclaimed roadmap row. QA2-V06 ("ABS modulates the handbrake") was
closed by a pin that could not fail, and the scaling was still wrong:
`total_brake * brake_scale` multiplied the **mechanical handbrake** by the ABS
release pressure, contradicting the comment above it. Combined brake+handbrake —
the drift entry, and the prologue's destroyed-car path — spun a locked rear wheel
up to **11.77 rad/s**. `brake_scale` now scales the service brake only and both
ABS targets use `service_torque`; with the handbrake off the shipped handling is
numerically identical, so no feel moved under a QA label. V12's friction ellipse
is now pinned through the chassis (ratio `0.648 = 1/√(1+1.2²)`, red at `1.005`
with `combination_scale` reverted), and its doc states honestly that the ellipse
is **inert in every sustained state** this model can reach.

### Engine — assets, net, platform

- `ow-asset`: three real load-path defects — non-triangle primitive modes now
  fail with a typed error instead of drawing wrong geometry; the triangle count
  is index-first and mode-aware; sparse accessors are rejected instead of being
  decoded as dense. Plus the fallible TOC reserve.
- `ow-net` / netplay: `WSAEMSGSIZE` no longer tears down the link, the session
  layer's `mark` runs **after** a successful AEAD open so a forged in-window
  frame cannot consume a sequence number, and the consumer boundary now drops
  (and counts) the three datagram classes that used to be fatal — with an
  explicit discardable list and a wildcard that stays fatal, so a future
  condition fails closed. `Ed25519Identity` is exported from the crate root,
  which the documented surface had omitted.
- `prologue/src/{level,collision,actors}.rs`: the tag matrix. "Solid" was three
  different questions answered inline in three places and one implementation —
  `ground_height_with_step` — had **no tag filter**, so a door top was walkable
  ground; the integration test that failed was *pinning the defect* in its own
  comment. One `impl ColliderTag` now answers `supports_stance` /
  `blocks_movement` / `blocks_rays`, which also makes an opened door (retagged
  `Door → Floor`) stop blocking sight and fire. `resolve_spawn`, the production
  path behind `spawn_cops`, had **no test at all**.
- `ow-audio`, `ow-render` texture streaming, `ow-world` terrain overlap,
  `ow-physics` heightfield, `ow-platform` window focus, `ow-input` device
  removal: each closed earlier in the wave with its own pin (see
  `docs/ROADMAP.md`).

### Prologue — HUD, mission, weapons, camera, netplay

HUD placements are safe at any window size (four fixed-pixel sites, pinned at
1280×720 — exact `Rect`/`Vec2` equality for the speedo and pause panels,
`approx` within 1e-4 for the status line and the prompt/subtitle panels); mission triggers no longer fire on a
death-restart spawn (`trigger_needs_sync`, pre-fix `left: 1, right: 0`); the
weapon event buffer is reused across frames instead of reallocated; the enter/exit
key is a named constant shared with the reserved-key contract; and the PedAnimator
trace corrected the review's own premise — **F14 was stale**, the shipped ped
draws through `PedAnimator::from_model`, so those findings are player-visible
fixes, not latent ones.

One regression was caught by the second-pair diff review and fixed before the
commit: the first cut of the status line went through the measured
`right_aligned_x` and moved the readout **72 px right at 1280×720** — a visible
change no status-line defect required, and the new pin was asserting the moved
position rather than the historical one. `status_x` now keeps the historic
`win_w − 168` anchor (`STATUS_ANCHOR`) whenever the text fits and falls back to
the measured margin only when it would overflow, and the pin asserts `1112.0`
exactly at 1280×720 for the widest string the readout can produce.

### Documentation

`README.md`, `COMPARISON.md`, `BENCHMARKS.md` and the Arabic set were audited
against mechanically checkable claims and corrected where they were false as
written. `docs/design/net-authentication.md` gained §10, which states the
trusted-network assumption the shipped code actually makes: the session layer is
authenticated (AEAD, transcript binding, cookie challenge) while transport
control frames are **not**, so the usable deployment assumption is a path that is
not hostile, and "encrypted and authenticated" must not be written without that
qualifier until finding 4 lands.

## Honest limits

- **The comparison baseline is Ferge vs GTA V (RAGE) only.** There is no
  like-for-like timing harness, so no frame-rate or performance-parity claim is
  made anywhere in this tree. Where the Arabic documentation said "match and
  exceed AAA", that sentence is gone.
- **The swarm policy in `AGENTS.md` asks for ≥15 concurrent subagents.** The
  harness caps active children at 8, so the wave ran 8 durable lanes with
  non-overlapping file ownership. That is a hard cap, not a choice, and it is
  recorded here rather than claimed as compliance.
- **Two claims in the lane reports were weakened by the verification pass**: the
  particles `Rng::range` pin proves the range is *total* (the convex combination
  is now discriminated by an added "not all draws collapsed onto the minimum"
  assertion, which fails deterministically on the buggy form), and the two-bone
  IK zero-length pin proves the **composition** is total, not that the
  law-of-cosines guard is exercised on its own — two redundant guards catch it.
- **Open by decision, not by omission**: floors are no longer cover (a `Floor` is
  walkable furniture; the clean fix is a fourth `OpenDoor` tag, a public enum
  change deliberately not taken at commit time); the pause menu clips rather than
  scrolls below roughly 460 px; `security-net` #4/#7/#8 need design decisions;
  `wav.rs` reports a block-align case as `UnsupportedBits`.
