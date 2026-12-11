# QA wave 6 — merges review (`00d419b..45e3984`)

Scope: every source commit in `git log --oneline 00d419b..HEAD` at HEAD
`45e3984`, reviewed via `git show <hash>` plus HEAD code. Docs-only
`d0dc81e` skipped per task. Only real defects are counted (wrong
invariant, fail-open, panic, parity break, state clobber); style is not.

## Counts by severity

| Severity | Count |
|---|---|
| Critical | 0 |
| High | 1 |
| Medium | 2 |
| Low | 4 |
| **Total findings** | **7** |

## Findings

### F1 — High — INI parser drops non-lowercase `known_host.` keys, silently downgrading a pin to first-use trust (`245d128`)

- Where: `crates/platform/src/settings.rs:321-332` (exact-lowercase
  `raw.strip_prefix("known_host.")`), falling through to the generic
  branch at `:333-437` whose match has no `[net]` arm (`_ => {}` at
  `:437`).
- Evidence: at the parent commit the generic path lowercased the key
  (`key.trim().to_ascii_lowercase()`) *before* matching
  `("net", key) if key.starts_with("known_host.")`, so
  `KNOWN_HOST.example.com=<pin>` and `Known_Host.example.com=<pin>`
  parsed. After this commit the early `[net]` branch requires the
  literal lowercase prefix; an uppercase/mixed-case key falls through,
  lowercases to `known_host.…`, matches nothing, and is dropped. The
  host then has no entry in `known_hosts`, so the net layer builds an
  empty `TofuStore` (`crates/net/src/auth.rs:265-269` treats
  absent/whitespace as unpinned) and the next connection is first-use
  trust that pins whatever key is presented. This is exactly the
  "corrupt pin becomes no pin" failure the commit set out to eliminate;
  its new tests only use lowercase prefixes. (The app's own writer
  always emits lowercase, so the trigger is a hand-edited settings
  file — but every other key in this parser is case-insensitive.)
- Minimal fix: strip the prefix case-insensitively in the `[net]`
  branch (e.g. match the first 11 bytes with `eq_ignore_ascii_case`
  before slicing, or lowercase a copy of the key for the prefix test
  while slicing the original for the host). Add a regression test with
  `KNOWN_HOST.` / `Known_Host.` lines asserting the pin survives.

### F2 — Medium — Top-left epsilon band fails in f32 at realistic screen coordinates: both triangles can reject a shared-edge pixel (`8dd98aa`, `45e3984`)

- Where: `crates/render/src/deferred.rs:2344-2351` (`edge_covers`,
  `w >= -1e-5` owner / `w > 1e-5` non-owner) with the direct f32
  `edge()` at `:2332-2334`; same constants at
  `crates/render/src/rasterizer.rs:1456-1463` (per-pixel test
  `:1205-1210`).
- Evidence: in exact arithmetic the band partitions perfectly (see
  deep-dive C). In f32 it does not: `w` is a difference of products of
  magnitude up to ~10^6 at 1920×1080, whose ulp (~0.06–0.25) dwarfs the
  absolute `1e-5` tolerance, and the two triangles' edge values are
  computed from reversed operands, so they are not exact negations.
  Deterministic counterexample (IEEE-f32 evaluation of `edge()`,
  reproduced out-of-tree): A=(422.00635, 1191.2214),
  B=(1135.2972, 27.283276), pixel centre P=(778.5, 609.5) on segment
  AB. Owner orientation A→B (dy<0, top/left): `w = -0.03125 < -1e-5`
  → rejected. Reverse orientation B→A: `w = 0.0`, not `> 1e-5` →
  rejected. Both triangles reject P: a crack. The pre-commit rules
  covered this pixel (rasterizer accepted `w >= -1e-5`… in fact both
  old rules accepted one side: old deferred `< 0` accepts the
  `w = 0.0` side). A second instance: A=(440.23914, 1800.9512),
  B=(1445.2802, 377.31342), P=(942.5, 1089.5) gives
  `w_owner = -0.125`, `w_nonowner = 0.0`. The commits' "never dropped"
  invariant (deferred.rs:2338-2342, rasterizer.rs:1450-1454) therefore
  holds only for small coordinates like the 8×8 test fixtures.
- Minimal fix: compute the edge functions in f64 (the rasterizer
  already accumulates `d` in f64; promote its `a`/`dy` products too,
  and evaluate `edge()` in f64 in deferred), and/or scale the
  tolerance by edge length so it is a distance epsilon rather than an
  absolute edge-function epsilon. Add a large-coordinate
  shared-edge regression test.

### F3 — Medium — GPU deferred path now mutates the caller's bound VAO and restores nothing about it (`dd211c2`)

- Where: `crates/render/src/gpu_deferred.rs:2068-2080` (guard restores
  only `GL_CULL_FACE`; the VAO save/bind/restore was deleted), draws
  at `:2103`, `:2147`, … calling `bind_vertex_layout` at
  `:5292-5325`, which enables attribs 0–5,7,8 and sets client-array
  pointers in whatever VAO is currently bound;
  `disable_vertex_layout` (`:5327-5331`) only disables the arrays — it
  does not restore the caller's pointers/enabled bits. There is no
  `glBindVertexArray` left anywhere in the file.
- Evidence: before this commit the frame bound its own VAO and the
  guard restored the caller's. Now, if a caller enters with a non-zero
  VAO bound (the normal core-profile pattern; in-repo `GpuMesh::draw`
  is one such user, `crates/render/src/gpu_mesh.rs:183-190`), the
  deferred frame overwrites attrib pointers 0–8 in that VAO with
  pointers into transient Rust slices and clears the enabled bits on
  exit, corrupting the caller's vertex state; under a core profile
  the client-pointer draws themselves are invalid. The in-repo
  prologue sequence happens to enter with VAO 0 bound, so this is
  latent for the app but a real regression of the library contract the
  commit title claims ("restore the caller's GL state" — still only
  cull face is restored; the FBO/viewport/program leaks tracked as
  ROADMAP Next item 4 are untouched).
- Minimal fix: keep the no-owned-VAO decision but bind VAO 0 for the
  frame and restore the previously bound VAO in the existing guard
  (query `GL_VERTEX_ARRAY_BINDING` at entry, bind 0, rebind on drop),
  or explicitly document/assert a VAO-0 precondition.

### F4 — Low — Software shadow-depth rasterizer was not migrated to the top-left rule (`45e3984`)

- Where: `crates/render/src/deferred.rs:2534`
  (`if w0 < 0.0 || w1 < 0.0 || w2 < 0.0`) in `raster_depth_triangle`,
  used for directional/spot/point software shadow maps
  (`:1128`, `:1208`, `:1315`); depth update is min-wins at `:2542-2544`.
- Evidence: every on-edge texel is accepted by *both* triangles here,
  so the shadow depth is the minimum of the two, whereas the GPU path
  (real GL) and now both colour/G-buffer rasterizers write only the
  owner's depth. When the two triangles sharing an edge sit at
  different depths, a texel whose centre lies exactly on the shared
  edge (common with grid-aligned ortho shadow projections) gets the
  non-owner's depth in software but the owner's on GPU — a one-texel
  software/GPU shadow-parity divergence, the class of defect
  `45e3984` was meant to close.
- Minimal fix: apply the same `edge_covers`/`is_top_left_edge` pair
  in `raster_depth_triangle` (winding is already normalised there at
  `:2509-2514`).

### F5 — Low — World-camera escape distance is not rechecked after the `+1e-4` / `max(min_distance)` adjustment (`71c2e26`)

- Where: `crates/world/src/camera.rs:237-263`. The walk loop only
  grows `containing_exit` while the probe *at* `containing_exit` is
  inside a box; the returned `(containing_exit + 1e-4).max(min_distance)`
  is never re-probed.
- Evidence: a box whose padded entry lies in
  `(containing_exit, containing_exit + 1e-4]` still contains the
  returned point (inside its padding margin), and with a large
  configured `min_distance` a box starting between the exit and
  `min_distance` contains the returned point in real geometry
  (e.g. exit at 2.25, `min_distance = 3.0`, next wall's real face at
  2.8 → resolved distance 3.0 is inside the wall). The
  "never parked inside geometry" invariant (`:190-192`) is therefore
  not quite airtight.
- Minimal fix: after computing the candidate distance, run one final
  containment pass at the candidate point and, if it is inside a box,
  extend to that box's exit (reusing the existing loop with the probe
  at the candidate distance).

### F6 — Low — `GroundField::cell_covered` still does unchecked `ix + 1` / `iz + 1` (`ba56aa6`)

- Where: `prologue/src/level.rs:440-445`, directly below the hardened
  `sample_covered` (`:382-396`).
- Evidence: `field.cell_covered(usize::MAX, 0)` on any well-formed
  field whose `(MAX,0)` corner clamps to a covered sample panics on
  integer overflow in debug builds (`ix + 1`), and wraps to a wrong
  answer in release. The commit's own test exercises
  `sample_covered(usize::MAX, usize::MAX)` (`:1730`) but not
  `cell_covered`. Internal callers are bounded (`height_at`/
  `normal_at` use `cell_coords` cell indices, ≤ resolution−2), so
  this is a hostile-public-API residual, not a production crash path.
- Minimal fix: use `checked_add` in `cell_covered` (return `false`
  on overflow), mirroring `sample_covered`.

### F7 — Low — Minimap `push_blip` validates the source but not the anchor or the difference (`4f9eaed`)

- Where: `prologue/src/app.rs:1173-1177` (checks
  `position` finite, then pushes `position - player`), consumed at
  `prologue/src/hud.rs:851-860` and `:1814-1816`.
- Evidence: with a non-finite anchor (`mission.car.pos()` /
  `player.position()` NaN) every blip offset becomes NaN and, for
  huge finite endpoints, can overflow to ±inf. `project_offset`
  (`hud.rs:852-860`) maps any non-finite input to `Vec2::ZERO`, so
  all blips collapse onto the minimap centre (a fabricated centre
  stack) instead of being skipped — against the helper's stated
  intent (`app.rs:1170-1172`). Visual only, and requires an already
  corrupt anchor.
- Minimal fix: in `push_blip`, also require `player.x/z` finite and
  check the computed differences are finite before pushing.

## Deep dives

### A. Atomic TOFU pin + INI hex round-trip (`245d128`)

Atomic decision — **sound in the session path**. `check_and_store`
(`crates/net/src/auth.rs:239-249`) performs compare-and-pin under a
single lock acquisition; the early `check` (`session.rs:694`) is now
only a pre-filter and the decision is re-taken atomically after
signature verification and key installation (`session.rs:730-736`),
with the loser failing via `fail()` (`:449-456`), which wipes the
installed key (`forget_secrets`, `:462-466`) and closes the session
(receive short-circuits on `State::Closed`, `:529-531`, so retained
`session_id`/`peer_public` cannot be revived). The new unit tests
(sequential interleaving, 64-round two-thread barrier race, and a
`RacingVerifier` session test) all pass. Residual, not counted: the
legacy `store()` (`auth.rs:222-227`) remains public and non-atomic;
it is documented as such and has no in-tree callers after this
commit.

INI hex round-trip — **lossless for every encoder-produced pin,
with the F1 exception**. Writer side (`settings.rs:285-292`,
`539-548`): `clean_known_hosts` now drops only empty host/pin;
`encode_ini_text` (`:497-503`) keeps readable tokens verbatim and
hex-escapes everything else (comment markers, controls, `=`, >255
bytes, literal `hex:` prefix). Reader side (`:321-332`): `[net]`
`known_host.` lines are taken from the raw (not comment-stripped)
line, host/value are hex-decoded and trimmed; malformed hex
(`hex:zz`, odd length, invalid UTF-8) is returned verbatim
(`:506-515`) and then rejected by `TofuStore::from_persisted`
(`auth.rs:265-273`) — fail closed. Verified classes from the new
tests: oversized, leading `;`/`#`, control chars, embedded newline,
literal `hex:00` — all round-trip and reach the net layer (the
commit's `corrupt_pin_classes_are_preserved_for_the_net_layer` and
`hand_written_pin_lines_keep_comment_markers` tests pass). So no:
a corrupt pin produced by this writer can no longer become "no pin"
— except F1's uppercase-prefix lines (dropped on read), and the
by-definition-empty cases: empty or whitespace-only pin text, which
both layers already define as "unpinned" (`settings.rs:326`,
`auth.rs:267-269`) — consistent, not a downgrade. Two non-counted
notes: hand-written trailing `; comment` text after a pin is now
part of the pin (fail-closed availability change for hand-edited
files, pinned by the new test at `settings.rs:1053-1060`); and a
hand-written valid `hex:` payload decodes to different text, but
reaching a *valid* pin that way requires a crafted 128-hex-digit
payload in a file the writer already controls.

### B. Mission checkpoint reload, beat arming, fail-screen headlights (`a387b4d`)

Checkpoint reload — **sound**. `save_checkpoint` (`mission.rs:469-476`)
captures `reload_progress()` only while `is_reloading()`, alongside
`magazine`/`reserve` from the same instant, and binds them to the
checkpoint via `checkpoint_shots_source`. `restart_from_checkpoint`
(`:505-527`) rebuilds the weapon from that checkpoint and replays
the reload through the public API: `begin_reload()` cannot spuriously
fail for a snapshot-consistent checkpoint because the captured state
satisfied its guards (`weapons.rs:464-470`: magazine < full,
reserve > 0, not already reloading — `consume_shot` is blocked while
reloading, so nothing mutates the magazine mid-reload), and the
`is_reloading()` re-check at `:524` covers any inconsistency anyway.
Replay algebra is exact up to f32 rounding:
`total − total·progress ≈ reload_left` at capture
(`weapons.rs:450-456`). `enter_stage` re-saves the checkpoint
(`mission.rs:576` → `:398` etc.), re-capturing the resumed progress,
so repeated restarts are stable. The new test
`checkpoint_restart_resumes_an_in_progress_reload` passes, including
magazine refill on completion. (Benign side effect, not counted:
`begin_reload` queues a `ReloadStarted` event on the fresh weapon
that the next `update` drains — the player hears/continues the reload
sound on respawn, which matches "reload resumes".)

Beat arming — **sound**. `arm_after` is captured from
`subtitle_time` *after* `say("BRAD…", 3.0)` in the same
`enter_stage` call (`mission.rs:397-401`, `:771`), the check
`manager.context.total_time >= beat.arm_after` runs before
`manager.update(dt)` in `tick_script` (`:724-727`), and both clocks
advance only inside the same `!menu.open` app block with the same
`dt` (`prologue/src/app.rs:493-497`),
using raw (unscaled) `dt` on both sides (`mission.rs:617` vs
`script.rs:249`), so pause and time-scale cannot desync them.
`beat_end` (`mission.rs:1643-1649`) is diagnostic-only; its
wanted-based classification can in principle mislabel, but wanted is
only ever set by the beat during PoliceArrival (`:552`, `:595`,
`:734` are the only writes), so no false "Completed" path is
reachable in normal play. All 10 beat tests pass.

Fail-screen headlights — **sound**: the `Failed` early return
(`mission.rs:623-629`) now calls `latch_headlights()` (`:690-699`),
and `headlights_on()` (`:703-706`) correctly drops the
Getaway/TrainCrossing stage term on the fail screen while keeping
dusk-ambient lights. Test passes.

### C. Top-left ownership in both rasterizers (`8dd98aa`, `45e3984`)

Exact-arithmetic verdict: **partition is correct and crack-free;
the failure is f32 representation (F2), plus the shadow omission
(F4)**. Both implementations normalise winding to positive signed
area before classifying edges (`rasterizer.rs:968-987`,
`deferred.rs:2382-2391`), then classify an edge `b−a` as top/left
iff `dy < 0 || (dy == 0 && dx > 0)` in y-down screen space
(`rasterizer.rs:1476-1478`, `deferred.rs:2364-2366`). In y-up GL
window space (dy, dx negated) this is the standard
`dy > 0 || (dy == 0 && dx < 0)` rule for the same geometric
triangle; the diagonal and horizontal cases in both new tests match
GL ownership (top-right triangle owns the NW–SE diagonal, the
triangle below a horizontal edge owns it as its top edge).
Complementary edges of two triangles sharing an edge always get
opposite classifications (dy and dx both flip), so exactly one side
is the owner. With `edge_covers` (owner `w >= −ε`, non-owner
`w > ε`): a pixel at signed distance δ inside the non-owner has
owner-coordinate −δ; the owner covers it iff δ ≤ ε, the non-owner
iff δ > ε — the union is the whole line, no gap and no double-cover,
and the ε-band that used to prevent cracks is preserved *as a
partition* rather than as double-writes. The rasterizer's span
narrowing (`rasterizer.rs:1123-1184`) still solves for the old
superset `w >= −1e-5` for every edge, so it remains a conservative
(no-skip) interval under the new stricter non-owner test — verified
by reading the margin construction, and the equivalence tests pass.
One GL-consistent caveat, not counted: a pixel centre landing
exactly on a shared *vertex* is rejected by every incident triangle
(each has one non-owner edge with w=0 there) — real GL has the same
property; it needs exact half-integer vertex alignment.

Where it breaks is representation (F2): ε=1e-5 is absolute in
edge-function units, while f32 cancellation error at screen scale
is ~10^3–10^4 times larger, so "workers ≥ −ε on the owner side"
does not guarantee coverage. And `raster_depth_triangle` (F4) still
uses the pre-rule test, so software shadow maps remain the odd
path out.

## Per-commit verdicts

| Commit | Subject | Verdict |
|---|---|---|
| `8285ef5` | varint minimality | No defect. Rejection condition (`byte == 0 && shift > 0`, `serialize.rs:185-189`) is exactly "terminating zero group after the first byte", which is equivalent to non-minimal for LEB128; overflow at shift 28 (`:180-182`) is checked before the minimality test, so 6-byte/capped forms are rejected as overflow. All callers abort the packet on error. Tests pass. |
| `4f9eaed` | minimap blips | F7 (Low) only. Stage→objective mapping reads the same level markers as mission logic; dead cops filtered; far blips rim-pin via the HUD. |
| `71c2e26` | world camera inside-collider | F5 (Low) only. Escape-walk terminates (each growth strictly increases the exit along the ray, bounded iterations), snap-without-damping is correct. |
| `a387b4d` | mission beat/headlights/checkpoint | No counted defect; see deep-dive B. |
| `245d128` | atomic TOFU + INI persistence | F1 (High); otherwise sound, see deep-dive A. |
| `dd211c2` | GPU VAO revert + state restore | F3 (Medium). Resource bookkeeping removal is clean; the state contract regressed. |
| `ba56aa6` | geom wheels/ground fields | F6 (Low) only. Disc winding verified against the `disc()` basis construction (`geom.rs:205-219`: t×b reproduces the intended normal for ±X), dynamic lamps exist at the removed baked offsets (`vehicles.rs:960-967`) and are drawn for procedural/fallback models (`:652-654`, `:615-617`); the still-open fallback police-car cylinders (`level.rs:1660-1671`) are fully enclosed by the closed dynamic wheel overlay (`vehicles.rs:828-841`, `:868`), so not a visible defect. |
| `8dd98aa` | rasterizer top-left rule | F2 (Medium). |
| `45e3984` | deferred top-left rule | F2 (Medium), F4 (Low). |

## Tests run (targeted only, per task)

All passing, no failures:

- `cargo test -p ow-net --lib varint` — 3 passed
- `cargo test -p ow-net --lib tofu` — 8 passed
- `cargo test -p ow-net --lib first_use` — 4 passed
- `cargo test -p ow-platform --lib known_host` — 2 passed
- `cargo test -p ow-platform --lib corrupt_pin` — 1 passed
- `cargo test -p ow-world --lib camera` — 14 passed
- `cargo test -p ow-render --lib shared_edge` — 2 passed
- `cargo test -p ferge-prologue --lib minimap` — 13 passed
- `cargo test -p ferge-prologue --lib checkpoint_restart_resumes` — 1 passed
- `cargo test -p ferge-prologue --lib beat` — 10 passed
- `cargo test -p ferge-prologue --lib the_fail_screen_still_latches_the_headlights` — 1 passed
- `cargo test -p ferge-prologue --lib ground_field` — 3 passed
- `cargo test -p ferge-prologue --lib fallback_suv` — 2 passed

## External failures

None in the targeted runs above. Not exercised (labelled external):
any real GL-context behaviour of `dd211c2` (driver acceptance of
client arrays under the default VAO vs a named VAO is driver/profile
dependent and was argued from the spec, not measured) and the full
workspace suite (excluded by the task). F2's counterexamples were
reproduced by evaluating the same IEEE-f32 edge arithmetic
out-of-tree (values recorded in the finding), not by a workspace
test.

Counts: Critical 0, High 1 (F1), Medium 2 (F2, F3), Low 4 (F4–F7).
Top 3: F1 INI uppercase-prefix pin drop (fail-open); F2 top-left
f32 both-reject crack; F3 GPU VAO caller-state clobber.
