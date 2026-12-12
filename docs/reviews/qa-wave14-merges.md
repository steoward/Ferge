# QA wave-14 merges review — `2fe28f6..e36563d`

Read-only review of every source commit in `git log --oneline 2fe28f6..HEAD`
(HEAD `e36563d`), using `git show <hash>` per commit. Docs-only `6d676bd` was
skipped per tasking. Only this report file was written; no source, test or
config files were modified (`git status` clean before writing).

Method: per-commit diff inspection at HEAD line numbers, caller greps for
behavior-change impact, and targeted test filters only (no workspace-wide
build):

| Targeted run | Result (from `test result:` line) |
|---|---|
| `cargo test -p ow-net --lib` | 169 passed |
| `cargo test -p ow-ecs --lib` | 35 passed |
| `cargo test -p ow-core --lib` | 44 passed |
| `cargo test -p ow-audio --lib -- wav reverb` | 37 passed |
| `cargo test -p ow-animation --lib -- retarget::` | 8 passed |
| `cargo test -p ow-render --lib -- gpu_mesh vertex_array` | 17 passed |
| `cargo test -p ferge-prologue --lib -- gta_rig cold_open train_finale police_arrival cinematic gl_owners` | 14 passed (incl. the real-fragment tests — the local `game/assets` fragment **is present**, so `real_fragment_skeleton_loads_when_available` and `every_available_fragment_candidate_is_accepted` exercised the real skeleton, not the vacuous path) |
| `cargo test -p ow-net --doc` | 0 tests, ok |

(PowerShell wrapped cargo's stderr and reported exit code 1 on each run; every
run printed `test result: ok` with 0 failed, quoted above.)

## Counts by severity

- **High: 0**
- **Medium: 2** (F1, F2)
- **Low: 8** (F3–F10)

Top 3: **F1** (deferred frame misdraws when the advertised GpuMesh VAO is
kept bound), **F2** (the GL teardown invariant does not cover AssetLibrary —
the largest texture owner), **F6** (cinematic rail hard-cuts on stage
transition instead of fading out).

External / unverifiable here (labeled, not counted as failures of the
commits): live-GL-driver behavior of the VAO snapshot/restore and of F1
(mock-tested only; no GL context in this environment — see F1), and impact of
the intentional public-API breaks (`client_secure` signature, removed
`KeyExchange::public_key_len` default) on out-of-tree callers, none of which
exist in-tree (all in-tree callers updated and green).

## Findings

### F1 — Medium — `32ecdb2`: deferred frame draws client indices through the caller's element buffer

- `crates/render/src/gpu_deferred.rs:5549-5603` (`VertexArrayState` captures
  VAO binding, array-buffer binding and attribs 0–8 — no element-array-buffer
  field), used at `:2099-2109`; frame draws at `:2133,:2177,:2216,:2316,:2654`
  pass `object.indices.as_ptr()` (a host pointer) to `glDrawElements`.
- The commit's own contract (module doc, `gpu_deferred.rs:21-26`) says a
  caller such as `GpuMesh` "can therefore keep its own VAO bound across a
  deferred frame". A `GpuMesh` VAO always has an element buffer bound
  (`crates/render/src/gpu_mesh.rs` `create_with` binds the EBO into the VAO).
  The file contains **no** `GL_ELEMENT_ARRAY_BUFFER` bind/unbind at all
  (grep: zero hits outside tests), so with such a VAO bound every frame draw
  interprets the host pointer value as a byte offset into the mesh's EBO:
  `GL_INVALID_OPERATION`/out-of-range reads, driver-dependent garbage or
  crash — exactly the use case the commit advertises. Normal prologue entry
  (VAO 0, no EBO) is unaffected, which is why this is latent, not shipped-live.
- Minimal fix: capture `GL_ELEMENT_ARRAY_BUFFER_BINDING` with the caller VAO
  (it is per-VAO state), bind element buffer 0 for the frame, and restore it
  in the same guard; extend `MockVertexArray` with an element-binding slot
  and a test that the frame's draws see buffer 0 while the caller's binding
  returns afterwards.

### F2 — Medium — `cbae37d`: teardown invariant is real for field order but does not cover the biggest GL owner, and the pinning test cannot catch a new mis-ordered field

- `prologue/src/app.rs:94-152,460-462,1891-1894`; `prologue/src/render.rs:909-913,1575-1583`;
  `prologue/src/assets.rs:1173-1180`.
- Deep-dive (is `window` really dropped last on every path?): **yes for
  struct-field drops.** Normal return and the smoke early returns
  (`app.rs:435,440`) reach `app.shutdown()` at `app.rs:1894`; a panic in the
  loop unwinds past `shutdown()` but fields still drop in declaration order
  (`renderer` :102 → … → `window` :151 last), and `Renderer::drop` +
  nested `GpuDeferred::drop` (`gpu_deferred.rs:5167-5217`, deletes its
  textures/FBOs/cascade/TAA targets) run while the context lives.
  `App::new` failure paths are also safe: `window` is the first local
  (`app.rs:197`), so reverse-order local drops still drop it last, and a
  `Renderer::new` internal failure drops the partial renderer while the
  caller's window is alive. There is no `process::exit` in `prologue/src`
  (grep: none), so no path bypasses drops entirely.
- **But coverage is not what the commit claims.** `shutdown()` /
  `Renderer::drop` release exactly one object: `water_normal_tex`
  (`render.rs:909-913`). `AssetLibrary` — declared "before window" and named
  in the invariant — has **no `Drop` impl and no `glDelete*` anywhere**
  (grep over `assets.rs`: none), while `upload_textures` (`assets.rs:1173`)
  uploads every texture and records `gl_id`s (`:186,:1376`). Those handles
  are never deleted on any path; they are freed only when the context is
  destroyed. Declaration order therefore has zero effect for `assets`, and
  the pinning test `gl_owners_are_declared_before_the_window` gives false
  assurance: it asserts only that the two named strings precede
  `window: NativeWindow`, so a future GL-owning field added **after**
  `window` (line 151) still passes, and it does not assert `window` is last.
  (Context, pre-existing and not counted here: GL programs are never deleted
  anywhere in `crates/render` — grep `glDeleteProgram`: none — so program
  objects also rely on context destruction.)
- Minimal fix: give `AssetLibrary` a real teardown (iterate `textures` +
  `gta_materials`, `glDeleteTextures` each non-zero `gl_id`, zero it) called
  from `App::shutdown` or as `Drop` guarded like `GpuMesh`'s; strengthen the
  test to assert `window` is the **last** field in the struct body.

### F3 — Low — `d4b6d2a`: `Engine::update` now advances elapsed time before listeners/render (observable semantics change)

- `crates/core/src/engine.rs:92-93,106-117`. Previously `run()` added `dt`
  to elapsed **after** `update()`+`render()`; now `update()` adds it before
  `process_events()` (`:116`) and before `render()`. A listener reading
  `get_elapsed_time()` during dispatch, or a render system reading it, now
  sees the current frame included — the opposite of the old contract — and a
  manual `engine.update(dt)` caller (the public API) silently gains elapsed
  accumulation it did not have before this commit.
- Impact is latent: grep shows no production in-tree caller of `Engine`
  (only its own tests and the facade doctest `src/lib.rs:17`), and the
  sanitization/saturation logic itself is correct (`:107,:114`, fps cap).
- Minimal fix: restore accumulation to `run()` after `render()` (keeping the
  sanitized `dt` store in `update`), or document the new contract on
  `update` explicitly, including listener visibility. Also consider pinning
  listener-visible elapsed in the new tests.

### F4 — Low — `ea37756`: `Health::is_alive` ≡ (`ratio() > 0`) equivalence fails at subnormal extremes

- `crates/ecs/src/component.rs:38-40,65-73,84-90`. `is_alive` is
  `sanitize_current(current,max) > 0.0`; with `current = f32::from_bits(1)`
  (≈1.4e-45) and `max = f32::MAX`, `is_alive()` is true while
  `ratio()` underflows to `0.0` — alive with a zero ratio, the exact
  inconsistency the commit message claims to eliminate. Its test table
  (`:185-209`) has no such case.
- Behavior-change verdict (the deep-dive question): for every state reachable
  through `Health::new`/`take_damage`/`heal` (the only in-tree gameplay
  construction is `Health::new(100.0)`, `crates/gameplay/src/lib.rs:63,460`)
  old and new agree. The change bites only hand-poisoned public fields
  (e.g. `max = ∞/-10/0` with `current > 0`: previously alive, now dead) —
  and that direction is consistent with `heal`/`take_damage`, which clamp
  such states to 0 on next use. So no normal gameplay change; the claim to
  fix is only the doc/test overstatement.
- Minimal fix: implement `is_alive` as `self.ratio() > 0.0` (single source of
  truth) and add the subnormal case to the table.

### F5 — Low — `ee0aa25`: "complete humanoid" gate does not require spine or neck

- `prologue/src/gta_rig.rs:24-39,60-80` (gate at `:73-80`).
  `REQUIRED_HUMANOID_JOINTS` lists pelvis/head/limb ends but not
  `Spine0..3`, `Neck`, or clavicles. Concrete counterexample: take the
  fallback skeleton and rename `SKEL_Spine0..3`/`SKEL_Neck_1` to `PROP_*` —
  `skeleton_from_rage` still returns `Some`, and retargeting then drives the
  head with the whole spine/neck bind-posed. Real fragments are unaffected
  (verified locally: existing candidates accepted, real-skeleton test
  green), so this is a gate-strength gap, not a live regression.
- Minimal fix: add `Spine0..=Spine3` and `Neck` to the required list (the
  fallback at `gta_rig.rs:131-137` already provides them).

### F6 — Low — `b92e1ac`: scripted-camera release hard-cuts the rail instead of fading out

- `prologue/src/mission.rs:1901-1925` (`scripted_camera` /
  `release_scripted_camera` → `camera.stop_rail()`),
  `prologue/src/camera.rs:617-626` (`stop_rail` drops the rail immediately,
  "a cut, by design"), called on stage exit at `mission.rs:832,876`.
- Whenever a stage ends before the rail's own `blend_out` finishes, the view
  snaps from the blended rail pose to the gameplay pose in one frame. This
  is reachable in-shipped-content timing, not just tests: the train finale
  starts its rail at the crash (`mission.rs:1280-1308`, rail elapsed 0) and
  `Passed` fires at `t > 6.4` (`:1309-1312`), i.e. ≈3.0 s of rail against a
  3.6 s path span with full weight still applied (`camera.rs:323`
  `RAIL_BLEND_SECONDS = 0.6`, weight reaches 0 only at `elapsed >= duration`,
  `:712-717`); the cut is currently masked only by `fade` reaching 1.0 in
  that beat. The commit's own cold-open test pins the hard cut
  (`stage_time = 8.05` after 2 s of rail → `rail.is_none()`, view exactly
  gameplay).
- Minimal fix: on stage exit, if the rail is still active, let
  `update_rail` run its fade-out (stop advancing the stage beat but keep
  updating the rail until `weight == 0`), or start an explicit fade-out
  state; keep the immediate drop only for the restart/`reset_effects` path.

### F7 — Low — `80d51eb`: the type-level "secure constructor cannot be unauthenticated" guarantee is bypassable through the still-public generic constructor

- `crates/net/src/secure.rs:108,125` (secure constructors delegate to
  `Session::client_with_trust`), `crates/net/src/session.rs:249`
  (`pub fn client_with_trust`). `SecureSession::client_with_trust(config,
  ChaCha20Poly1305Aead::new(), X25519KeyExchange::new(),
  TrustPolicy::Ephemeral, verifier)` compiles today — the production
  primitives plus ephemeral trust through the alias the commit hardens. The
  typed `AuthenticatedTrust` subset therefore guards only callers who choose
  `client_secure`; it does not make an unauthenticated secure session
  unrepresentable as claimed (`secure.rs` module doc).
- Minimal fix: narrow `client_with_trust` visibility for the secure alias
  (e.g. keep it public for custom generic `Session<A,K>` users but add a
  `debug_assert!(!trust.is_unauthenticated())`-style loud guard or a
  doc-hidden wrapper on the secure path), and soften the module claim until
  then. Note `client_secure`'s signature change and the removed
  `public_key_len` default (`crates/net/src/crypto.rs:110`) are intentional
  fail-closed breaks; all in-tree callers compile and pass.

### F8 — Low — `9a72912`: equal-rank duplicate bones are tie-broken by raw name bytes (deterministic but arbitrary); helper prefixes also reject previously-mapped generic names

- `crates/animation/src/retarget.rs:89-143` (rank, `bone_variant` only
  demotes bare `skel_neck`, `:123-129`), `:137-143` (prefix list, incl.
  bare `"bag"` with no underscore), `:329` (`best_humanoid_bones`, candidate
  key `(rank, name, index)`).
- Deep-dive verdict for real rigs: **sound.** Ranking is per-skeleton, so
  Mixamo source (`mixamorig:*`, rank 1) → GTA target (`SKEL_*`, rank 0)
  cannot cross-contaminate; helpers (`IK_Head`, `RB_Neck_1`, …) are rejected
  before identity matching; the one real alias pair (`SKEL_Neck` vs
  `SKEL_Neck_1`) is handled by `bone_variant`; `Root`/`Spine3` gaps from
  Mixamo are documented (`:16-31`) and tested. Locally, the real GTA ped
  mapping test in `ee0aa25` (`gta_rig.rs:345-357`, every mapped target is
  the first canonical bone, no duplicate targets) passes against the real
  300+ bone fragment through this ranking.
- Residual: two same-family, same-variant duplicates (e.g. generic `Head`
  vs `head`, or `mixamorig:Neck` vs a second neck spelling) resolve by
  byte-order of the name — order-independent, but the winner is whichever
  spelling sorts first, not necessarily the deform bone the mesh is skinned
  to. And the prefix gate is now also applied to generic rigs, so a generic
  bone formerly mapped (`bag_head` → `Head` via substring) is now silently
  unmapped. No in-tree rig hits either case today.
- Minimal fix: prefer the bone that is an ancestor of the most other mapped
  bones (or the first in hierarchy order) as an additional tie-break before
  name, and require the underscore forms (`bag_`) in the prefix list.

### F9 — Low — `b9d8815`: upload paths drain the caller's GL error queue and check only one error at the end

- `crates/render/src/gpu_mesh.rs:207,273,313`
  (`while api.get_error() != GL_NO_ERROR {}` at the start of
  create/update_vertices/update_indices), single-error check after create.
- Draining is needed to attribute failures, but it also silently discards
  errors queued by unrelated caller code before the call, and the post-check
  consumes only the first queued error — with multiple failures (e.g. both
  `glBufferData` calls failing), residue stays queued for the next caller.
  The fake-GL tests model a single pending error, so this is untested
  against a real queue. Sanitization, triangle filtering, overflow rejects,
  binding restore and idempotent release themselves verified correct by
  inspection + the 17 targeted tests (incl. `Vertex` is `#[repr(C)]`,
  `mesh.rs:3`, so `offset_of!` layout matches the old hardcoded offsets).
- Minimal fix: drain into a count and `eprintln!`/debug-log the discarded
  count in debug builds; after an upload, loop `get_error` until
  `GL_NO_ERROR` when deciding inertness, and report the first error code.

### F10 — Low — `e36563d`: variable-length-key rejection is tested on the server HELLO path only

- `crates/net/src/session.rs:387-393` (client local key), `:597-601`
  (server peer key — tested, `variable_length_peer_keys_are_rejected_before_the_transcript`),
  `:636-639` (server local key), `:707-711` (client WELCOME peer key).
  The latter three sites have no non-32-byte test. I read all four: each
  calls `transcript_key` (`crates/net/src/auth.rs:364-366`) before any
  transcript hash, shared-secret use, or `Send` output, and failures go
  through `fail()`/`reset_handshake()`, so the behavior is correct — this is
  a coverage gap only.
- Minimal fix: add a WELCOME-side analog of the HELLO test (33-byte peer key
  via the existing `VariableKeyExchange` test double) and a `generate()`
  returning 16 bytes for the local-key sites.

## Deep-dive: transcript fixed-width proof (`e36563d`) — holds

Every `digest()` input in the handshake is fixed-width by type or by
boundary check: `transcript_t0` (domain const + `u16` + 4 suite/role bytes,
`auth.rs:351-357`), `transcript_t1`/`transcript_t2` (all `[u8; 32]` fields,
`auth.rs:377-393`), `derive_session_id` (domain + `t2`), `welcome_signature_message`
(domain + `t2`), `confirm_body` (role domain + `t2` + `u32`). Concatenation
of fixed-width fields is injective, so distinct field tuples cannot share a
preimage. The four variable-length `Vec<u8>` entry points are gated before
hashing: client local (`session.rs:387`), server peer (`:597`, after the
line-507 `public_key_len` check), server local (`:636`), client peer
(`:707`); the wire-side `expect("32 bytes")` at `:712-713` is unreachable
because `identity_pk`/`signature` are read with fixed `read_raw(32)` /
`read_raw(64)` at `:692-696` (same pattern for nonces at `:575-578,:682-685`).
One doc inconsistency worth a follow-up (not counted): `crypto.rs:104-110`
reserves `public_key_len() == None` for schemes that "cannot be safely
bound", yet the session now safely accepts exactly-32-byte keys from such
schemes via `transcript_key` — the trait doc should say so.

## Per-commit verdicts

| Commit | Verdict |
|---|---|
| `32ecdb2` VAO state restore | F1. Snapshot/restore logic itself correct (mock-proven, incl. unwind); element-buffer gap is the defect. Pre-existing residual (not counted): cascade setup at `:2070-2072` still runs before the guard and clobbers caller FBO/texture state (wave-6 F3 remainder). |
| `cbae37d` GL teardown order | F2. Field order/locals audit passes; coverage + test strength fail. Assets.rs retarget-allocation move itself clean. |
| `d4b6d2a` core timing/unload | F3. Sanitization, `u128` accounting (exact after `usize` saturation, `resource.rs:72,93`), and panic-isolated `unload_all` verified; elapsed-visibility semantics changed. |
| `ea37756` ECS stage order/Health | F4. `SystemStage` derived `Ord` matches declaration/execution order; `Health` change gameplay-neutral except poisoned fields (deep-dive above). |
| `c69ac04` reverb/WAV | **Clean.** AABB reformulation equivalent for finite boxes and correct for huge/degenerate/infinite bounds and non-finite positions (`reverb_zone.rs:83-129`; sphere poison degrades to weight 0). WAV up-front `sound_format` (`wav.rs:143,163-179`) closes the empty-data bypass; allocation is data-bounded (`:137-148`). |
| `ee0aa25` gta_rig humanoid gate | F5. Real fragment accepted locally (all candidates), finite-all-bones does not reject the real 300+ bone rig; gate list incomplete as noted. |
| `b92e1ac` mission rails | F6. Rail drive/release wiring, `camera_reset` consumption (restart sets a non-`Failed` stage, so the `Failed` early return at `mission.rs:827-834` cannot strand it), and malformed-path fallback all verified. |
| `3117ac8` resolved camera view | **Clean.** `view()` guarantees finite, non-zero look direction (`camera.rs:1046-1054`), so `listener_pose` normalization is safe; `simulate`→`update_audio`→`present` ordering re-resolves one consistent pose; no remaining `camera.pos` audio/LOD reads in `app.rs` (grep). |
| `80d51eb` net crypto surface | F7. `AuthenticatedTrust` conversion, X25519 fixed-length declaration (`rustcrypto.rs:191`) plus `valid_peer_public` (`session.rs:503-511`), and the `mem::take` secret scrub (`rustcrypto.rs:172`, the only generation path) verified. |
| `9a72912` retarget ranking | F8 (residual). Real-rig behavior verified locally; see deep-dive. |
| `b9d8815` gpu_mesh lifecycle | F9. Create/update/draw/release hardening verified against the fake GL (binding restore, inert-on-failure, overflow rejects, no-copy fast paths); error-queue handling is the residual. Production note: `GpuMesh` has no in-tree production caller (grep), so F1's live impact awaits a caller that binds its VAO across frames. |
| `e36563d` transcript typing/trust gating | F10 (coverage). Proof holds (above); `#[cfg(test)]`-only `TrustPolicy::default` breaks no in-tree production caller (net lib + doc tests green). |
