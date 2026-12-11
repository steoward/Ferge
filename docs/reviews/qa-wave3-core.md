# QA wave 3 — core crates (net / audio / world / core / ecs / input)

Reviewer pass over HEAD `eb95f91`. Read-only: this report is the only file written.

## Scope and method

The task named the range `git log --oneline 3d6a0a0..HEAD`, but three of its named
examples (`5e70b6f`, `41aefc3`, `0102509`) are ancestors of `3d6a0a0`, so the literal
range excludes them. I therefore reviewed the inclusive wave `5e70b6f^..HEAD` filtered
to the scoped paths (`crates/net/`, `crates/audio/`, `crates/world/`, `crates/core/`,
`crates/ecs/`, `crates/memory/`, `crates/input/`, `crates/math/`, `crates/platform/`).
That filter yields exactly five commits, each inspected with `git show` and traced
against the live code at HEAD:

| Commit | Subject | Scoped files |
|---|---|---|
| `5e70b6f` | foundations: checked id allocation | `core/event.rs`, `core/resource.rs`, `core/scene.rs`, `ecs/entity.rs`, `ecs/world.rs` |
| `41aefc3` | world: camera-first eviction, deterministic load order, scale-safe water | `world/streaming.rs`, `world/terrain.rs`, `world/water.rs` |
| `0102509` | audio: reject non-finite play positions, isolate audibility counter | `audio/audio_system.rs`, `audio/master_bus.rs` |
| `3d6a0a0` | net: latch sequence exhaustion only when a payload needs a sequence | `net/transport.rs` |
| `a2d57a3` | input: keep modifier chords alive across latched sub-frame taps | `input/input_system.rs` |

Explicitly skipped per task: `70e8920` (asset), `64e6dd0` (physics). No commit in the
wave touches `crates/memory/`, `crates/math/` or `crates/platform/`.

## Summary

- **High: 0. Medium: 1. Low: 8.**
- All six scoped crates' lib tests pass at HEAD (503 tests, see Test evidence).
  No external failures were observed in the scoped crates.

## Findings

### F1 (Medium) — Input: `prev_keys` modifier fallback fires chords after a genuine modifier release

- **Where:** `crates/input/src/input_system.rs:521-537` (`modifier_held`, prev-keys
  fallback at :527-533), gated in `binding_state` at :669-671; snapshot synthesis in
  `crates/input/src/device.rs:96-103`.
- **Evidence:** With tap latching enabled, `modifier_held` accepts a modifier that is
  `pending_tap` **or present in `prev_keys`**, not just currently down. `prev_keys`
  cannot distinguish a synthesized tap-prev (`keys || pending_tap`, device.rs:98-99)
  from a genuinely held key in the previous snapshot. Concrete trace:
  1. Frame 1: Ctrl held, Space up. `update()` → chord binding yields no state;
     snapshot sets `prev_keys[ctrl] = true`.
  2. Between updates: release Ctrl, then press Space (held).
  3. Frame 2 `update()`: `modifier_held(ctrl)` is true via `prev_keys` even though Ctrl
     is up and was released before Space was pressed; `keyboard_key_state(space)`
     returns `Pressed` via `pending_tap`. The Ctrl+Space chord fires although the
     modifier was not held at any point during frame 2's window after its release.
  The same fallback delays every genuine modifier release of a held chord by one frame
  (chord stays `Held` for one extra update). The commit's test
  (`sub_frame_chord_tap_keeps_the_modifier`) only covers the intended tap case; the
  genuine-release case above is untested. Scope: opt-in latch mode only
  (`set_latch_sub_frame_taps(true)`); default behaviour is unaffected.
- **Minimal fix:** Record synthesized-prev separately in
  `Keyboard::update_with_taps` (e.g. `tapped_prev[index] = latch_taps && pending_tap[index] && !keys[index]`)
  and have `modifier_held`'s prev-fallback consult only that bit. The `pending_tap`
  fallback already covers the press frame; synthesized-prev covers the release frame;
  a genuinely held-then-released modifier would no longer smear across the boundary.
  Add a regression test: Ctrl held one frame, released, Space pressed next frame →
  no chord.

### F2 (Low) — Net: payload re-queued on sequence latch has no extraction path; post-latch `queue()` reports the wrong error

- **Where:** `crates/net/src/transport.rs:531-542` (re-queue on latch),
  `:300-302` (generic failed check in `queue()`), `:343-346` (`is_failed` contract).
- **Evidence:** On latch the payload is correctly restored to the queue front with
  byte accounting intact (see verdict for `3d6a0a0` — no loss, no double-count). But
  `ReliableChannel` exposes no way to get queued payloads back out (`queued_len` /
  `queued_bytes` only), and `is_failed`'s contract is "discard and recreate" — so a
  driver that discards the channel silently loses the latched payload and everything
  behind it, despite the re-queue implying preservation. A repo-wide grep shows no
  in-tree consumer of `is_failed`/`take_error`/`poll_outgoing` outside
  `transport.rs` itself (Loopback's `take_errors` API aside; `prologue` has no
  `ReliableChannel` user yet), so this is currently a library-contract issue rather
  than a live production loss. Separately, after a sequence latch, `queue()` returns
  `TransportError::PeerUnresponsive` (:301) instead of `SequenceExhausted`, because
  the generic `failed` check precedes the stored error.
- **Minimal fix:** Add a drain API for queued payloads (e.g. `take_queued() -> Vec<Vec<u8>>`)
  usable after failure, or document explicitly that queued payloads are lost when a
  failed channel is discarded. Return the latched error from `queue()` when
  `error == SequenceExhausted`.

### F3 (Low) — Foundations: exhaustion panics are undocumented on four of five public entry points (reachability: effectively unreachable)

- **Where:** documented correctly at `crates/core/src/event.rs:43-56`
  (`EventBus::subscribe`); undocumented at `crates/core/src/resource.rs:45-53`
  (`ResourceManager::register`, no doc comment at all), `crates/core/src/scene.rs:126-135`
  (`Scene::create_node`), `crates/ecs/src/world.rs:32-47` (`World::create_entity`),
  `crates/ecs/src/entity.rs:133-138` (`EntityBuilder::build`; the private helper at
  :102-108 is documented, the public `build` is not).
- **Evidence / reachability:** All five allocators are `u64` counters with
  `checked_add(1).expect(...)`. Exhaustion needs 2^64 allocations
  (≈584 years at 10^9 allocations/sec) — not reachable in production outside of
  test injection. The panic behaviour itself is the right fail-closed choice
  (wrapping would alias live ids; `unsubscribe`/`get`/slot reuse would corrupt
  unrelated entries), and no lock-poisoning cascade follows: `core` and `ecs` use
  `parking_lot::RwLock` (resource.rs:3, scene.rs:2, ecs/world.rs:2), which does not
  poison on unwind, and the EventBus/builder paths panic on atomics before taking
  any lock. State is also left consistent: on panic the counter stays at `u64::MAX`
  and nothing is inserted (asserted by the commit's tests, all passing).
  Note on scope honesty: only `event.rs` and `ecs/entity.rs` had production changes
  in `5e70b6f`; the `resource.rs`/`scene.rs`/`ecs/world.rs` hunks are tests pinning
  pre-existing checked code (verified against the parent revision).
- **Minimal fix:** Add a `# Panics` section to the four public functions mirroring
  `EventBus::subscribe`'s wording. No behaviour change.

### F4 (Low) — World streaming: a non-finite camera position unloads the entire desired set; eviction protection silently collapses

- **Where:** `crates/world/src/streaming.rs:243-247` (raw `camera_pos`/`velocity`
  stored), `:171-178` (`distance_to_bounds` propagates NaN through `clamp`),
  `:228-240` (`determine_lod(NaN)` → `None`), `:308-315` (stale unload loop),
  `:391-397` (protection via `contains_point`).
- **Evidence:** `update(Vec3::new(f32::NAN, 0.0, 0.0), …)` makes every
  `distance_to_bounds` NaN, so `determine_lod` returns `None` for every chunk, the
  desired set is empty, and the stale loop unloads **all** resident chunks that
  frame. Recovery is throttled by `max_loading_per_frame`, so one bad frame causes a
  visible multi-frame hole and reload churn. During that frame `contains_point(NaN)`
  is false for every chunk, so the new camera-protection tiers (2/1/0) all collapse
  to 0 — moot only because nothing is left to evict. The commit added the raw
  `last_camera_point` store without the finite-sanitisation the same commit added to
  water query points. (A NaN *velocity* alone is benign: `f32::min` discards the NaN
  focus distance and camera protection still applies.)
- **Minimal fix:** Sanitise in `update`: if `camera_pos` is non-finite, keep the last
  finite camera point (initialise to `Vec3::ZERO`); treat non-finite `velocity`
  components as zero in `predict_focus_point` (:223-225). Add a test that a NaN-camera
  update does not unload resident chunks.

### F5 (Low) — World streaming: saturating memory accounting diverges from resident bytes after unload

- **Where:** `crates/world/src/streaming.rs:345-348` (`saturating_add` on load),
  `:365-368` (`saturating_sub` on unload in `unload_chunk`).
- **Evidence:** The invariant `current_memory_bytes == Σ resident chunk sizes` breaks
  once saturation occurs. With two resident chunks of `usize::MAX` bytes (the
  commit's own test constructs exactly this), accounting saturates at `usize::MAX`;
  unloading one chunk computes `MAX.saturating_sub(MAX) == 0` while the other
  `MAX`-byte chunk is still resident — the budget then believes the world is empty
  and `enforce_memory_budget` stops evicting the survivor. Requires absurd claimed
  sizes (≥2^63 total), hence Low, but the commit's stated goal was exactly that
  accounting must not wrap in release; saturation trades the wrap for a silent
  under-count.
- **Minimal fix:** Recompute the total from `active_sectors` inside
  `enforce_memory_budget` (only runs when over budget), or clamp
  `memory_size_bytes` at `WorldChunk` registration to a sane ceiling well below
  `usize::MAX / 2`.

### F6 (Low) — World terrain: `height_at_registered` picks among overlapping chunks in HashMap order

- **Where:** `crates/world/src/terrain.rs:353-357` (new in `41aefc3`); same
  `values().find_map(...)` pattern pre-exists in `height_at` (:341-345) and
  `height_at_current_lod` (:404-409).
- **Evidence:** `TerrainStreamer.chunks` is a `HashMap<SectorId, TerrainChunk>` and
  `register_chunk` (:289-302) imposes no non-overlap precondition. If two registered
  chunks overlap in XZ with disagreeing heights, `height_at_registered` returns
  whichever the hash iteration visits first — different across manager instances —
  so border normals from `normal_at` (:366-398) become instance-dependent. The
  commit widens this pre-existing pattern from resident-only to *all registered*
  chunks, enlarging the overlap surface. Normal tiled terrain (shared-edge samples
  authored consistently) is unaffected. Also note `normal_at` mixes sources:
  centre chunk is found at :367-370 but `h_center` comes from the resident
  `height_at` at :372, which under overlap may be a different chunk than the
  stencil centre.
- **Minimal fix:** Iterate in deterministic order (collect ids, sort, then
  `find_map`), or document/test a non-overlap precondition on `register_chunk`.
  Prefer the centre chunk's own height for `h_center`.

### F7 (Low) — World water: `surface_height` can overflow to infinity for extreme finite level+amplitude

- **Where:** `crates/world/src/water.rs:151-153`; sanitisation in `wave_params`
  (:104-135) bounds each field separately but not their sum.
- **Evidence:** `level` and `wave_amplitude` are each accepted up to `f32::MAX`.
  With `level = 3.0e38`, `wave_amplitude = 3.0e38`, `wave_length = 8.0`,
  `wave_direction = RIGHT`, at `pos.x = 2.0` the phase is π/2 (sin = 1) and
  `surface_height` returns `3e38 + 3e38 = inf` in `f32`. Downstream,
  `classify_shore` then reports `Underwater` (inf orders by sign) and
  `buoyancy_factor` saturates to 1.0, so impact is contained — but it contradicts
  the finite-return intent stated at :137-139 and tested only for amplitude 1.0 /
  default level. The phase path itself is f64 and cannot overflow for finite `f32`
  inputs (`wave_phase` :140-148 verified: |along| ≤ ~6.8e38, cycles ≤ ~1e77, both
  finite in f64), and `normal_from_slope` (:159-165) correctly rescales.
- **Minimal fix:** In `wave_params`, cap `amplitude` at `f32::MAX - level.abs()`
  (or clamp the sum in `surface_height`). Add the extreme pair above to the
  finite-return test.

### F8 (Low) — Audio: non-finite-position rejection is documented on only one of four public play entry points

- **Where:** rejection at `crates/audio/src/audio_system.rs:250-254` (single choke
  point in `start_voice`, used by all four entry points — good); documented only on
  `play_sound` (:202-204). `play_sound_on` (:216-218), `play_looping_sound`
  (:221-223) and `play_looping_sound_on` (:226-233) say nothing about rejection;
  their docs don't even reference `play_sound`.
- **Evidence:** A caller using `play_looping_sound(id, Some(pos))` with a garbage
  position gets a silent `false` with no documented contract. The asymmetry with
  `set_sound_position` (ignore non-finite, keep old position, :529-542, :248-249
  comment) is intentional and now consistent in code, just not in docs. Behaviour
  change risk is otherwise low: rejection happens before any slot is consumed, so a
  NaN emitter can no longer evict a real voice (pinned by
  `a_non_finite_position_is_rejected_instead_of_admitted_loud`, passing).
- **Minimal fix:** Add the non-finite rejection sentence to the three other entry
  points (or a shared doc note on `start_voice` referenced from each).

### F9 (Low) — Audio: three `u32` id counters still wrap silently (release) / panic (debug)

- **Where:** `crates/audio/src/audio_system.rs:183-189` (`register_sound`:
  `*next_id += 1` then `sounds.insert(id, …)`), `:371-376` (`start_voice` voice id),
  `:807-813` (`add_reverb_zone`). All are `u32` with unchecked `+= 1`.
- **Evidence:** Same defect class `5e70b6f` fixed for `u64` ids in core/ecs, left
  in a file this wave touched. At 2^32 allocations the counter wraps in release
  (debug builds panic on overflow): a wrapped sound id silently *overwrites* the
  live sound registered under that id; a wrapped zone id makes `remove_reverb_zone`
  delete both duplicates (`retain` at :819-824); voice ids collide in the public
  `voice_ids()` / `set_voice_occlusion` / `set_voice_priority` surface (:601-634,645).
  Reachability is low — 4.3×10^9 registrations (voice ids churn fastest) — hence Low
  despite the silent-aliasing consequence.
- **Minimal fix:** `checked_add(1).expect("… id space exhausted")` matching the
  foundations pattern, or widen voice ids to `u64`.

## Commit verdicts (the scrutinised questions)

### `3d6a0a0` (net latch) — correct; no payload loss, no double-count

Traced `poll_outgoing` (`crates/net/src/transport.rs:398-572`) end to end:
`queued_byte_count` is decremented on pop (:524) and restored exactly once on every
re-queue path (:527 pending-bytes-full, :539 sequence latch); the latched payload is
pushed to the queue front, restoring FIFO order; `latch_sequence_exhaustion` (:811-816)
only sets `failed`/error. Subsequent calls early-return at :425-433, so the latch
branch cannot re-enter and double-count or re-queue twice. Retransmits already
emitted earlier in the same call are still returned to the caller. The two new tests
pass, as does the full `ow-net` lib suite (144 tests). Residual issues are F2 only
(no drain API; wrong error variant on post-latch `queue()`).

### `5e70b6f` (foundations ids) — fail-closed and consistent; documentation gap only

See F3. All five sites panic before insertion with the counter unmoved, under
`parking_lot` locks or bare atomics, so a caught panic leaves a usable, unpoisoned
object whose allocator is permanently (and correctly) exhausted. No production
reachability at `u64` scale.

### `41aefc3` (world) — eviction change correct; residuals F4–F7

Camera-first protection is implemented as described (protection tiers 2/1/0 at
streaming.rs:391-397, sorted ascending at :408-413 with oldest-access then
farthest-from-camera; the final `SectorId` tiebreak pre-existed this commit). The
camera chunk cannot be evicted ahead of any other chunk while over budget, and the
new load-order tiebreak (:276-280) makes equal-distance loads deterministic. The
terrain border-normal residency independence and the water scale-safety changes
(spelled out in F6/F7 for the remaining edges) otherwise check out, including the
buoyancy fraction equivalence `t²(3−2t)` and f64 phase computation.

### `0102509` (audio) — rejection correct; race test pins a pre-existing fix

The non-finite rejection sits in `start_voice`, the single funnel for all four
`play_*` entry points, before voice admission — no slot is consumed and no incumbent
is evicted (test-verified). The per-instance audibility counter correctly replaces
the shared static. The `a_zero_cap_race…` test passes and its invariant genuinely
holds at HEAD (cap re-check under the voices lock at :308-313 plus
store-before-sweep in `set_voice_cap` at :647-654), but note the re-check pre-dates
this commit (present in `0102509^`); the commit adds the regression test, not the
fix. Residuals: F8, F9.

### `a2d57a3` (input chords) — intended tap case works; F1 is the one behavioural defect

The chord tap test passes and the no-latch contract is preserved. The `prev_keys`
fallback, however, proves only "held at previous snapshot", not "tapped in this
window" — see F1 for the false-positive trace and fix.

## Test evidence (targeted, per crate; no workspace build)

| Crate | Command scope | Result |
|---|---|---|
| ow-net | `-p ow-net --lib` (incl. 2 new latch tests) | 144 passed, 0 failed |
| ow-core | `-p ow-core --lib` (incl. 3 exhaustion tests) | 36 passed, 0 failed |
| ow-ecs | `-p ow-ecs --lib` (incl. 2 exhaustion tests) | 28 passed, 0 failed |
| ow-audio | `-p ow-audio --lib` (incl. cap-race + non-finite tests) | 112 passed, 0 failed |
| ow-input | `-p ow-input --lib` (incl. chord-tap test) | 84 passed, 0 failed |
| ow-world | `-p ow-world --lib` (incl. eviction/load-order/water tests) | 99 passed, 0 failed |

## External failures

None in the scoped crates. (The working tree carries unrelated uncommitted changes
from other owners — e.g. `crates/gameplay/src/script.rs` — which were not touched
or tested here.)
