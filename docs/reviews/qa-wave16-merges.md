# QA wave 16 — merges review (`317b83d..1bf1de2`)

Read-only review of the six source commits in `git log --oneline 317b83d..HEAD`
(HEAD `1bf1de2`); there are no docs-only commits in the range. Each commit was
inspected with `git show <hash>` and the cited HEAD code was re-read at the
file:line given. Severity counts **real defects only** (not style):

> **Later removals (noted 2026-12-15, wave-21 archaeology).** Two symbols this
> review cites as current no longer exist, so the `file:line` references below
> no longer resolve: `SessionTable::allow_hello` (findings at lines 29–73) was
> replaced by the stateless HELLO cookie challenge in `64ebff1`, and
> `prologue::render::overlay_projection` plus its test
> `overlays_use_the_resolved_taa_projection` (lines 96–116 and the evidence row at
> line 310) were removed by the TAA-projection work in `547f6d4`. The findings
> are kept as the wave-16 record they are.

| Severity | Count |
|---|---:|
| Critical | 0 |
| High | 0 |
| Medium | 2 |
| Low | 7 |
| **Total** | **9** |

Commits reviewed: `db85e2f` (net HELLO rate limit / baseline history / fuzz
pins), `fee8565` (animation exports), `8c93f03` (vehicle bone-name bound),
`fe7a995` (condvar drain, BMP buffering, cloth broadphase), `66bb2da`
(TAA overlay projection + forward-toggle refusal), `1bf1de2` (TAA history
ramp + resolve-containment docs/tests).

---

## Findings

### F1 — Medium — HELLO bucket is table-global: any flood starves all legitimate new handshakes, and a 1-byte HELLO spends a token

- **Where:** `crates/net/src/session.rs:1097-1104` (single `hello_tokens`
  bucket on the table), `:1198-1210` (`allow_hello`), `:1237` / `:1265-1271`
  (`handle` takes only `message, now`; token taken on the kind byte alone,
  before any length/version/identity validation in `Session::receive`,
  `session.rs:557-596`).
- **Evidence:** There is no source key anywhere in the admission path, so the
  bucket is shared by every client of the table (not merely clients behind
  one NAT). An attacker sustaining ≥ `DEFAULT_HELLO_RATE` (128/s,
  `session.rs:1114`) HELLOs keeps the bucket empty forever; legitimate
  clients' HELLOs are then silently dropped in the default `handle` path
  (`:1266-1270`) indefinitely. Existing sessions are unaffected — this is a
  *new-handshake* lockout only. Compounding it, a one-byte packet whose first
  byte is `KIND_HELLO` consumes a full token and does no other work, so the
  cheapest possible flood drains the budget at the maximum rate. The commit
  message/code comments (`:1082-1089`) acknowledge the missing stateless
  cookie, but the token-before-validation ordering makes the shared-bucket
  starvation cheaper than the comments imply.
- **Minimal fix:** (a) check a minimum HELLO length before `allow_hello`
  (still not sufficient alone); (b) move to per-source buckets — add a
  `handle_from(source: impl Hash + Eq, …)` that keys a bounded map of
  `(tokens, refilled_at)` per source, keeping the global bucket as a coarse
  backstop. The durable fix remains the cookie protocol the comments sketch.

### F2 — Medium — a non-finite (or far-future) `now` permanently bricks HELLO refill

- **Where:** `crates/net/src/session.rs:1198-1203` (`allow_hello`).
- **Evidence:** `elapsed = (now - self.hello_refilled_at).max(0.0)` is stored
  back unconditionally (`hello_refilled_at = now`). With `now = +inf`:
  elapsed is `inf`, tokens refill to burst (manufacturing a full bucket), and
  `hello_refilled_at` becomes `inf`. Every subsequent finite `now` computes
  `(finite - inf).max(0.0) = 0.0`, so no refill ever happens again; once the
  remaining burst tokens are spent, admission is dead until the table is
  recreated (losing all live sessions). Verified by evaluating the exact
  recurrence: `allow(inf)` admits and sets `refilled_at = inf`; finite calls
  thereafter only decrement. A huge finite timestamp (e.g. a wall-clock jump
  to `1e18`, then correction back) freezes refill until the clock catches up.
  The commit sanitises degenerate *configuration* (`:1178-1187`) and finite
  backwards jumps (pinned by
  `hello_rate_limit_sanitizes_degenerate_configuration`), but not `now`
  itself. `now` is caller-supplied, so this needs a caller bug — but the
  limiter is exactly the component that should not turn one bad timestamp
  into permanent, silent handshake denial. (NaN `now` is safe by accident:
  `f64::max(NaN, 0.0) = 0.0`, elapsed 0, nothing stored.)
- **Minimal fix:** at the top of `allow_hello`,
  `let now = if now.is_finite() { now } else { self.hello_refilled_at };`
  and only ever store a finite `now`. Add a pin: `allow_hello(inf)`, drain,
  then finite `now` values still refill.

### F3 — Low — refusing TAA on the forward path still clobbers the persisted `video.taa` preference on any unrelated settings save

- **Where:** `prologue/src/app.rs:298-307` (startup: comment says "The
  persisted setting is left untouched until the player edits it"),
  `:527-547` (any dirty menu field enters this block), `:545`
  (`self.settings.video.taa = taa`), `:547` (`persist_settings()`).
- **Evidence:** At startup on the forward/fallback path, `menu.taa` is forced
  to `false` (`:299`). Any later dirty save — volume, sensitivity, a binding
  — re-enters `:536-545`, where `settle_taa_request(false, false)` yields
  `false` and `settings.video.taa = false` is persisted. A user whose saved
  preference is `video.taa = true` silently loses it for the next deferred
  run merely by changing the volume on a fallback-path run, contradicting
  the startup comment's promise.
- **Minimal fix:** in the save block, only assign `settings.video.taa` when
  the path supports TAA or the player actually toggled the TAA row in this
  batch; otherwise leave `settings.video.taa` untouched (the menu row already
  shows the effective `false`).

### F4 — Low — overlay projection is recovered by inverting the view and trusting the stored view-projection; singular fallback is safe but the construction is needlessly fragile

- **Where:** `prologue/src/render.rs:746-758` (`overlay_projection`),
  `crates/render/src/gpu_deferred.rs:2156` (`taa_last_view_projection`
  initialised to `IDENTITY`), `:2197-2204` (`reset_taa_history` does **not**
  clear it), `:2208-2210` (getter), `:2301-2303` (set each frame).
- **Evidence:** Algebraically `lastVP * view⁻¹ = jittered_proj` when `view`
  is invertible, and the singular case correctly degrades to the plain
  `proj` (swim of ≤ 0.5 px for that frame, no garbage) — that part is safe;
  a `look_at` view is rigid (`crates/math/src/mat.rs:83-97`) so singularity
  is unreachable from `sanitized_camera_view`. The latent defect is trust in
  *staleness*: `reset_taa_history`/initial state leave `IDENTITY` (or a
  previous camera's VP) in the cell, and `overlay_projection` checks only
  `taa_active` and view invertibility — called before any render it would
  return `IDENTITY * view⁻¹` as the overlay projection. Today the sole
  production caller renders first (`prologue/src/render.rs:1250`) and reads
  at `:1261-1266`, so this is unreachable in-tree; it is a trap for the next
  caller. Numerically, recovering via the inverse also amplifies error for
  extreme eye positions where storing the projection directly is exact.
- **Minimal fix:** store `render_projection` itself (already computed at
  `gpu_deferred.rs:2301`) in a `last_projection` cell, clear it in
  `reset_taa_history`, and expose it; drop the inverse from
  `overlay_projection`.

### F5 — Low — BMP export now materialises the whole image in memory (was streamed)

- **Where:** `crates/render/src/rasterizer.rs:202-217`.
- **Evidence:** Byte-identity verified (see Deep-dive), but the perf change
  trades per-pixel `write_all` calls for a `Vec::with_capacity(image_size)`
  holding the entire BMP pixel array (~3 bytes/pixel) on top of the frame
  colour buffer. The old path streamed through a `BufWriter`; for very large
  framebuffers the new path can fail by allocation abort where the old path
  returned an `io::Error` or succeeded. Typical prologue sizes (720p ≈
  2.7 MiB) are unaffected.
- **Minimal fix:** buffer one row (`row_stride` reusable `Vec<u8>`) and
  `write_all` per row — same byte stream, bounded extra memory.

### F6 — Low — `local_to_model_into` doc promises a complete prefix, but an invalid skeleton panics mid-fill in release builds

- **Where:** `crates/animation/src/skeleton.rs:228-253` (doc claim at
  `:230-232`, `debug_assert!(skeleton.is_valid())` at `:239-242`,
  `out[parent as usize]` at `:250`).
- **Evidence:** The length-mismatch totality fixed by `fee8565` is real, but
  "The buffer always ends up a complete prefix, never partially filled" is
  false when a bone's parent is ≥ its own index (exactly what `is_valid`
  rejects, `:193`): in release the `debug_assert` is compiled out and
  `out[parent]` panics after `out.clear()`, leaving a partial prefix — the
  documented precondition ("must be a valid forest") makes this a caller
  contract violation, so severity is Low, but the absolute doc sentence
  overpromises.
- **Minimal fix:** either soften the doc to state the panic precondition, or
  make it genuinely total: `out.get(parent)` and treat a missing parent as a
  root (`*local`) for that bone.

### F7 — Low — TAA ramp's "exact running mean" holds only for pixels accepted every frame; weight also steps *down* at the cycle boundary

- **Where:** `crates/render/src/gpu_deferred.rs:3531-3542`
  (`taa_history_weight`), `:3132-3142` (weight used, then `taa_frame`
  incremented unconditionally), TAA fragment `:854-872` (rejection paths
  resolve to `current`, bypassing the mix).
- **Evidence:** For a pixel rejected at frame *n* (disocclusion / moving
  surface), frame *n* resolves to `current` only, yet the global frame
  counter still advances; at frame *n+1* ≤ 15 the pixel is mixed with
  weight `(n+1)/(n+2)` against a history containing a single sample — e.g.
  rejection at frame 12 ⇒ frame 13 weights one sample at 13/14 ≈ 0.93
  instead of the exact-mean 1/2. This is pre-existing (global counter vs
  per-pixel accumulation), but `1bf1de2` extends the over-weight window from
  frames 10-15 (old cap 0.9) up to 0.9375. Separately the ramp is
  non-monotonic at the boundary: frame 15 = 15/16 = 0.9375, frame 16 drops
  to the 0.9 cap. Impact is bounded by the 3×3 clamp (ghost ≤ local
  contrast) and confined to the first cycle after a reset. The settled-image
  question is answered in the Deep-dive: **no asymptotic change**.
- **Minimal fix:** qualify the doc comment ("exact running mean for pixels
  whose history was accepted on every frame since the reset; the clamped
  box bounds rejected pixels") — a per-pixel accumulation count texture is
  the real fix but is out of scope for this commit's size. Optionally note
  the intentional 0.9375 → 0.9 step.

### F8 — Low — vehicle bone-scan linearity pin is a wall-clock ratio test (flaky by construction)

- **Where:** `crates/asset/src/gta.rs:4218-4240`.
- **Evidence:** `large < small * 12` with `small` floored at 2 ms means the
  256 KiB bounded scan must finish in ≳24 ms of *best-of-three* time; on a
  loaded CI machine the debug-build scan (16 384 candidates × 128-byte
  bounded reads) can exceed that and fail spuriously, while the 2 ms floor
  can also mask a genuinely quadratic small case. The bounded-read behaviour
  itself is correct (`crates/asset/src/rage.rs:261-266` returns `None` with
  no NUL in the first `max` bytes); only the *pin* is fragile. It passed
  locally (whole test ≈ 0.04 s).
- **Minimal fix:** replace the timing assert with a deterministic bound —
  e.g. count bytes/chars examined via a test-only instrumented read, or
  assert on a much larger size ratio with a generous absolute ceiling —
  rather than a 12× wall-clock ratio.

### F9 — Low — cloth broadphase allocates its expanded-collider list on every `collide()` call

- **Where:** `crates/physics/src/cloth.rs:329` (`Vec::with_capacity` inside
  `collide`), called once per solver iteration from `:307-312`.
- **Evidence:** Exactness is verified (Deep-dive), but the allocation recurs
  every iteration of every `update`, including when all particles are pinned
  or the particle list is empty, and when colliders ≪ particles the saved
  per-particle expansion work may not repay a fresh heap allocation per cell.
  Colliders only change via `add_collider`/`clear_colliders` (`:257-261`),
  so the expanded list + union could be cached scratch invalidated there.
- **Minimal fix:** hoist `expanded`/union into a `Cloth` scratch field
  recomputed only when the collider list version changes.

---

## Deep-dive verdicts

**HELLO token bucket (`db85e2f`).** Yes, legitimate clients can be locked
out, by both vectors asked about. (i) *Shared source:* the bucket is global
(see F1) — a sustained flood at the refill rate starves every new handshake
indefinitely, and even non-malicious bursts (e.g. a reconnect storm after an
outage, or clients retransmitting HELLO over a lossy link — each retransmit
spends a token *and* fresh key-exchange work before the id-collision drop in
`admit_hello`) can self-starve the table. (ii) *Clock jumps:* finite
backwards jumps are handled correctly (no refill, no rewind — pinned by
test), and finite forwards jumps can only refill to the burst cap; but a
non-finite/far-future `now` is stored and freezes refill permanently (F2).
What the bucket does achieve — bounding unauthenticated key-exchange work to
burst+rate — is proven by the counting test (`generate` called exactly
twice for five HELLOs at burst 2).

**BMP byte-identity (`fe7a995`).** Verified identical. The new encoder emits
the same 54-byte header, bottom-up BGR rows, and zero padding (logic at
`crates/render/src/rasterizer.rs:199-217` is a pure packing of the old
per-pixel writes); the added test (`:2190`, width 5 ⇒ 1 padding byte,
distinct rows) compares against an independently written reference encoder
and passes. Only reservation is the whole-image allocation (F5).

**Cloth broadphase exactness (`fe7a995`).** Exact. The union AABB is the
componentwise min/max of the *expanded* colliders, i.e. a superset of every
individual expanded box (this holds even for inverted boxes, whose expanded
interval is empty and can never contain a point). A particle outside the
union is outside every collider, so skipping is sound; the snapshot
`position` used for the broadphase test cannot be stale in a harmful way,
because if it is outside, no correction would have moved it. NaN positions
fail every comparison and fall through to the exact test (which never moves
them), +Inf positions likewise; non-finite colliders are dropped in the same
order as before, preserving the correction sequence bit-for-bit. The
bit-exact equivalence test (`cloth.rs:915-941`, verbatim pre-change loop,
30 steps × overlapping/far/non-finite colliders) passes. Residual: F9
(allocation), and expanded bounds can overflow to ±Inf for extreme finite
colliders — but that matches the pre-change arithmetic exactly, since the
same expansion expressions are reused.

**TAA overlay projection recovery (`66bb2da`).** Correct in the production
flow and the singular-view fallback is safe (returns the finite plain
projection; worst case ≤0.5 px swim for that frame). The recovery is
algebraically exact when the view is invertible and the stored VP belongs to
the current frame — guaranteed today by call order
(`prologue/src/render.rs:1250` renders, `:1261-1266` reads). The fragilities
are latent, not live: no staleness/identity validation (F4).

**TAA history ramp (`1bf1de2`) — does it change the settled image?** No.
Numerically (old = `min(frame,16)/(…+1)` capped at 0.9; new = `frame/(frame+1)`
for frame < 16, else 0.9): frames 0-9 identical (0, .5, .667, …, .9);
frames 10-15 differ (old .9 vs new .909, .917, .923, .929, .933, .9375);
frames ≥ 16 identical (0.9) in both. So the steady-state EMA — the settled
image — is unchanged; only the state *at* frame 16 differs (exact 16-sample
mean vs tail-weighted mix), and that difference decays as 0.9^k (≈1% after
~44 frames). The new transient is the intended uniform first cycle
(induction on `resolvedₙ = (1−wₙ)cₙ + wₙ·resolvedₙ₋₁` with `wₙ = n/(n+1)`
gives the exact running mean for pixels never rejected — see F7 for the
rejected-pixel caveat and the 0.9375→0.9 boundary step).

**Condvar drain (`fe7a995`).** Sound. `AsyncStreamer::wait`
(`crates/asset/src/async_streamer.rs:498-509`) checks the completion queue
under the lock before parking, so no completion can be missed between the
check and the wait; one `notify_one` per completion matches the single
waiter in `read_many_with_workers` (`prologue/src/assets.rs:1278-1295`);
queued completions are returned immediately on the next call, so bursts
drain one-per-call without parking. Unmatched completions cannot occur for
accepted submissions (id+path are indices built from exactly those), and
`None` (only after shutdown) breaks to per-slot errors instead of hanging.
The single-worker 48-read burst test passes. No finding.

**Vehicle bone bound (`8c93f03`).** Correct semantics: `cstr_bounded`
returns `None` when no NUL appears in the first 128 bytes
(`crates/asset/src/rage.rs:261-266`), which both the chassis scan and the
bone walk treat as rejection/break — a >127-byte name now truncates the walk
instead of rescanning the tail, and real names (`chassis`, `wheel_lf`) are
far below the cap. Only the timing pin is fragile (F8).

**Animation exports (`fee8565`).** `ScalarTrack` and `ClipChannel` are now
reachable at the crate root with a construction pin; sorted-key
preconditions are documented on all four track types; the docs-only
clarifications to `map_playback_time` match the code. Only finding is the
overpromised totality sentence (F6).

**Baseline history / fuzz pins (`db85e2f`).** `RecordOutcome` reporting and
`clear()` resync are behaviour-preserving (the `Replaced` early return skips
a capacity trim that cannot trigger since length is unchanged). LCG fuzz
pins for session/transport/snapshot parsers pass. No finding beyond F1/F2.

---

## Tests run (targeted filters only; no workspace build)

All passed; no external/environment failures observed.

| Filter | Result |
|---|---|
| `cargo test -p ow-net --lib hello_rate_limit` | 2 passed |
| `cargo test -p ow-net --lib baseline_history_reports` | 1 passed |
| `cargo test -p ow-net --lib arbitrary_` | 3 passed |
| `cargo test -p ow-animation --lib composition_types_are_reexported` | 1 passed |
| `cargo test -p ow-animation --lib local_to_model_into` | 2 passed |
| `cargo test -p ow-asset --lib vehicle_bone_scan` | 1 passed (≈0.04 s) |
| `cargo test -p ow-physics --lib broadphase` (+ `far_away_collider`) | 15 + 1 passed (incl. both new cloth tests) |
| `cargo test -p ow-render --lib bmp_export_is_byte_identical` | 1 passed |
| `cargo test -p ow-render --lib taa_history_weight_ramps` | 1 passed |
| `cargo test -p ow-render --lib taa_resolve_never_leaves` | 1 passed |
| `cargo test -p ow-render --lib taa_ema_phase_weights` | 1 passed |
| `cargo test -p ferge-prologue overlays_use_the_resolved_taa_projection` | 1 passed |
| `cargo test -p ferge-prologue taa_toggle_is_only_available` | 1 passed |
| `cargo test -p ferge-prologue a_taa_request_is_refused` | 1 passed |
| `cargo test -p ferge-prologue read_many_blocks_on_completions` | 1 passed |

Not run (labelled, not failures): full workspace suite (excluded by task
instructions) and the ignored GPU parity tests (no GL context exercised by
any filter above; the TAA unit tests run headless).

## External failures

**None.** Every targeted filter above passed in this environment.
