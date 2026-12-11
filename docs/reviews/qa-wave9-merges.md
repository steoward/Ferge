# QA Wave 9 — merges review (be75f9f..HEAD @ 3da867a)

Read-only review of `git log --oneline be75f9f..HEAD` (4 commits, no
docs-only commits in the range). Each commit was read with `git show`;
findings are at HEAD line numbers. No source, test, or config files were
modified; the only file written is this report.

| Commit | Files reviewed | Verdict |
|---|---|---|
| `68e5baf` fix(render): sanitize light parameters and guard PBR shader math | `crates/render/src/light.rs`, `crates/render/src/pbr_pipeline.rs` | Directionally sound; sanitizers are builder-only (M3), GLSL guards incomplete for `inf`/NaN bone indices (M4, M5) |
| `659f09e` fix(asset): enforce the smart-streamer budget and harden the legacy RSC7 reader | `crates/asset/src/smart_streamer.rs`, `crates/asset/src/rsc7.rs` | Budget/teleport/hostile-count fixes verified; eviction ranking is Y-distorted (M6) and RSC7 entry bounding does not bound output memory (M7) |
| `f40377f` fix(net): f64 interest distances, hard entity cap and wrap-safe baseline history | `crates/net/src/interest.rs`, `crates/net/src/replication.rs`, `crates/net/src/snapshot.rs` | f64 distances and step-by-step tick wrap verified; half-range residual (L5) |
| `3da867a` fix(platform): own GL context state, balance Win32 cursor/capture and validate symbol sizes | `crates/platform/src/window.rs`, `crates/platform/src/library.rs` | Same-thread GL/cursor fixes verified by the new tests; `get_symbol` remains unsound in safe code (H1), GL/capture ownership is still not thread-/steal-proof (M1, M2) |

## Counts by severity

- **Critical: 0**
- **High: 1** (H1)
- **Medium: 7** (M1–M7)
- **Low: 6** (L1–L6)
- **Total: 14 findings**

## Top 3 findings

1. **H1 (High)** — `Library::get_symbol` is a safe function that
   `transmute_copy`s a code address into an arbitrary same-size type.
   The new size check rejects oversized types but still lets safe code
   build a `Box<T>`/`&T` out of a function address and drop/dereference
   it. `crates/platform/src/library.rs:54-82`.
2. **M1 (Medium)** — GL context ownership is only fixed for the
   same-thread case. `NativeWindow` is `Send + Sync`, but `Drop` only
   checks the dropping thread's current context: deleting a context
   that is current on another thread fails (`ERROR_BUSY`), the result
   is ignored, the taken handle is lost, and the DC/window are still
   released. Concurrent `init_gl_context` can likewise overwrite and
   leak a context. `crates/platform/src/window.rs:363-364,908-965,1335-1338`.
3. **M6 (Medium)** — Smart-streamer eviction ranking uses the 3D
   distance to the sector centre, whose Y is fixed at 115 m. At ground
   level this makes a sector 200 m ahead outrank one 10 m ahead (and
   the sector under the camera), and makes HD LOD depend on where in
   the sector the camera stands. `crates/asset/src/smart_streamer.rs:186-199`.

## Deep-dive answers

### Platform window GL context ownership — Drop unbinding another window's context

- **Same-thread scenario asked about: fixed (verified).** `Drop` now
  unbinds only when `wglGetCurrentContext() == hglrc`
  (`window.rs:1335-1337`), and `set_vsync`/`get_swap_interval` restore
  the previous context (`window.rs:1004-1031,1221-1248`). The new test
  `test_context_ownership_is_preserved_across_vsync_and_drop` passes.
- **Residual:** the check is per-thread. `wglGetCurrentContext` returns
  the *calling* thread's context, and `wglDeleteContext` fails if the
  context is current on *another* thread. See M1. The restore in
  `set_vsync`/`get_swap_interval` is also best-effort (`let _ =`, lines
  1029/1246): if restoring the previous context fails, the function
  still returns its success value with this window's context current,
  contradicting the doc comment at lines 987-988 / 1211-1212. (Low
  likelihood single-threaded; folded into M1's fix direction.)

### `get_symbol` size check

- **What it fixes (verified):** `size_of::<T>() != size_of::<ptr>()` at
  `library.rs:57-63` correctly rejects oversized copies such as
  `[u8; 32]`; the new test passes.
- **What it does not fix:** equality of *size* says nothing about
  *type validity*. Any 8-byte type — including owning/smart types —
  can be materialised from a function address by safe code. See H1.
  No production caller of `get_symbol` exists in-tree (only the new
  test), so making it `unsafe` is cheap.

### Smart-streamer eviction ranking

- **Budget enforcement works (verified):** top-`max_resident_sectors`
  by priority, deterministic tie-break, teleport unload, cache prune;
  all 12 new `smart_streamer` tests pass.
- **Ranking quality does not (M6, L3):** priority/LOD are computed from
  the 3D centre distance (Y = 115), which dilutes the directional term
  for near sectors and inverts near/far order ahead of the camera; and
  there is no incumbency advantage, so cutoff sectors can thrash.

### Net baseline wrap comparison

- **Step-by-step wrap works (verified):** `tick_is_newer`
  (`snapshot.rs:306-308`) accepts `MAX-1 → MAX → 0 → 1` and still
  rejects a genuinely old tick; `baseline_history_survives_tick_wrap`
  passes.
- **Residual (L5):** serial arithmetic cannot distinguish "more than
  half the u32 range ahead" from "behind". A jump of ≥ 2^31 ticks
  between records (long idle period, or reusing one history across a
  tick reset) is rejected forever. `BaselineHistory` has no in-tree
  production caller, so this is a documented-limit issue, not a live
  freeze.

## Findings

### H1 — High — `get_symbol` transmute is unsound in safe code; size check is not a type check

- **Where:** `crates/platform/src/library.rs:54-82` (check at 57-63,
  `transmute_copy` at 82).
- **Evidence:** `get_symbol` is a safe `pub fn`. For any `T` with
  `size_of::<T>() == 8` (64-bit) the check passes and the symbol
  address bits become a `T`. Safe caller code can therefore write
  `let b: Box<u64> = lib.get_symbol("GetCurrentProcessId").unwrap();`
  and drop `b`, freeing the function's text address; or bind
  `&u64`/`Arc<u64>` to code bytes and dereference/decrement there.
  No `unsafe` block is required in the caller, so this is a safe-API
  soundness hole (the pre-existing hazard the commit set out to
  close; it fixed only the oversized-copy half). The new test at
  `library.rs:145` covers `[u8; 32]` rejection but not same-size
  wrong types.
- **Minimal fix:** make it `pub unsafe fn get_symbol` with a Safety
  contract ("`T` must be a function/raw pointer type whose ABI matches
  the symbol"), or constrain `T` via a sealed trait implemented only
  for fn pointers and raw pointers. In-tree callers: none outside the
  test, so the API break is contained.

### M1 — Medium — GL context ownership is thread-local, but `NativeWindow` advertises `Send + Sync`

- **Where:** `crates/platform/src/window.rs:363-364`
  (`unsafe impl Send/Sync`), `init_gl_context` at 908-965, `Drop` at
  1310-1339 (conditional unbind + unchecked delete at 1335-1338).
- **Evidence:** (a) Cross-thread drop: thread A calls
  `make_current()`; the window is moved to thread B and dropped.
  B's `wglGetCurrentContext()` is not this context, so no unbind
  happens, then `wglDeleteContext` returns `FALSE`/`ERROR_BUSY`
  (deleting another thread's current context is an error per MS-WGL
  docs) — the return value is discarded, the stored handle was
  already `take()`n and is lost (leak), and `ReleaseDC`/
  `DestroyWindow` (1347-1354) still run under thread A's now-dangling
  current context. (b) Concurrent init: the existing-context check
  (908-924) drops the lock before creation (953-965), so two threads
  calling `init_gl_context` simultaneously can both create contexts;
  the second `*self.hglrc.lock() = Some(hglrc)` (965) overwrites the
  first handle, leaking that context. The new ownership test covers
  only same-thread drop/vsync.
- **Minimal fix:** record the owning thread at creation and require
  GL calls/`Drop` on it (debug assert), or handle the busy case
  explicitly — if the context is current elsewhere, do not delete and
  do not destroy the DC/window underneath it; at minimum check the
  `wglDeleteContext` result and retain/requeue the handle instead of
  losing it. For init, hold the `hglrc` lock across
  check-create-store, or re-check under the lock before storing and
  delete the duplicate.

### M2 — Medium — Mouse-capture release uses a per-window bool, not system capture ownership; Drop leaves the cursor clipped

- **Where:** `crates/platform/src/window.rs:1094-1096`
  (`set_cursor_clipped(false)` unconditionally unclips/releases),
  `set_mouse_capture` at 1108-1117, `Drop` at 1310-1355.
- **Evidence:** the new guard only covers the never-captured case
  (tested). Steal sequence: `owner.set_mouse_capture(true)` (owner
  bool = true, system capture = owner); `other.set_mouse_capture(true)`
  (other bool = true, system capture = other via `SetCapture` at
  1093, clip = other's rect); `owner.set_mouse_capture(false)` —
  `was_captured` is true, so it calls `set_cursor_clipped(false)`,
  which `ClipCursor(null)` + `ReleaseCapture()`s, releasing *other's*
  live capture while `other.cursor_captured` still reads true and its
  `mouse_delta` keeps recentring. Separately, `Drop` balances the
  cursor-hide counter (1315-1321) but never calls `ClipCursor(null)`:
  a window dropped while captured leaves the 1092 clip rectangle in
  force after its HWND is gone.
- **Minimal fix:** before releasing, check
  `GetCapture() == self.hwnd` (and only unclip when this window held
  the clip); in `Drop`, if `cursor_captured.swap(false)` was true,
  `ClipCursor(null)` (+ conditional `ReleaseCapture`) before
  `DestroyWindow`.

### M3 — Medium — Light sanitizers are bypassable through pub fields; consumers do not re-sanitize

- **Where:** `crates/render/src/light.rs:49-63` (all fields `pub`),
  setters at 84-154.
- **Evidence:** every sanitized quantity is a pub field, so safe code
  can do `let mut l = Light::new("x", LightType::Point);
  l.intensity = f32::NAN; l.shadow_map_size = 0; l.direction =
  Vec3::ZERO;` and hand it to the renderer, defeating the commit's
  invariant. The deferred consumer path does not re-sanitize:
  `crates/render/src/deferred.rs:1926-1950` (`prepare_light`) copies
  `color * intensity`, `range`, cone cosines, `shadow_bias` raw into
  lighting math, so NaN/huge values propagate exactly as before the
  commit for any direct-assignment caller. (No in-tree production
  caller assigns light fields directly today; all uses go through
  `Light::new(...).with_*`, which is why this is Medium, not High.)
- **Minimal fix:** sanitize at consumption (in `prepare_light` and
  the GPU/rasterizer upload paths) using the same helpers, or make
  the fields `pub(crate)` with getters/setters. The former is the
  smaller change and also covers deserialized lights.

### M4 — Medium — Bone-index clamp still converts NaN/huge floats to int (undefined behaviour in GLSL)

- **Where:** `crates/render/src/pbr_pipeline.rs:71-74`.
- **Evidence:** `clamp(int(in_bone_indices.x), 0, 127)` — the
  conversion `int(float)` happens *before* the clamp. In GLSL 1.30,
  float→int conversion of NaN or out-of-range values is undefined
  behaviour, so a malformed mesh attribute (`NaN`, `inf`, `1e30` —
  exactly the hostile-asset case this commit targets) is not made
  safe by the clamp; behaviour is driver-dependent. Bone *weights*
  (76-79) are likewise unchecked, so NaN weights poison `skin_mat`
  and every skinned vertex position.
- **Minimal fix:** sanitize in float space first, e.g.
  `float fx = in_bone_indices.x; fx = (fx > 0.0) ? min(fx, 127.0) : 0.0;`
  (NaN fails `> 0.0` → 0; `inf` → 127), then `int(fx)`. Optionally
  apply the same finite/non-negative treatment (and renormalisation)
  to the weights.

### M5 — Medium — GLSL `non_negative` passes `+inf` through, reintroducing NaN via `0 * inf`

- **Where:** `crates/render/src/pbr_pipeline.rs:180-182`; uses at
  346 (sun colour/intensity), 395, 414, 422, 427-428 (fog).
- **Evidence:** `(x > 0.0) ? x : 0.0` maps NaN→0 but `+inf → inf`
  (unlike the Rust `non_negative`, which uses `finite_or`). With
  `u_fog_density = inf` and a fragment at the camera
  (`cam_dist = 0`): `exp(-0.0 * inf) = exp(NaN) = NaN`, `fog_factor`
  is NaN, `clamp(NaN, 0.0, 0.95)` is undefined (427-428), and the
  pixel mixes to NaN → `finite_hdr` (192-194) turns it black instead
  of fog-free. Same shape for sun intensity at `NdotL = 0` (346):
  `finite * inf * 0 = NaN` blacks out ambient-only pixels.
- **Minimal fix:** define the GLSL helper through the existing
  `bounded`: `float non_negative(float x) { return bounded(x, 1.0e15); }`
  (keeps `+inf → hi`, NaN → 0), matching `finite_hdr`'s cap.

### M6 — Medium — Streamer ranking/LOD use 3D centre distance (centre Y = 115 m), inverting near/far priority at ground level

- **Where:** `crates/asset/src/smart_streamer.rs:186-199`
  (distance, priority, LOD), centre defined at 75-76/89-97.
- **Evidence:** with a ground camera (y ≈ 1.7, Δy = 113.3 to every
  centre): a sector 10 m ahead has dist 113.7, horizontal dot
  ≈ 0.088, priority ≈ 0.0101; a sector 200 m ahead has dist 229.9,
  dot ≈ 0.87, priority ≈ 0.0111 — the far sector outranks the near
  one, i.e. priority is non-monotonic in distance ahead. The sector
  under the camera (XZ offset 0, direction straight up, dot = 0)
  scores only ≈ 0.0087. LOD has the same distortion: at camera y = 0
  the HD radius (120 m) is an XZ radius of only ≈ 34 m, and the
  camera's own sector flips HD→LOD1 purely by position within the
  sector (centre dist 115 m vs corner dist ≈ 128 m > 120 m). The new
  tests mask this by placing the camera at y = 115
  (`smart_streamer.rs:275,296,306`) — the centre height, not a ground
  camera. No in-tree production caller exists, hence Medium.
- **Minimal fix:** compute distance/direction in the XZ plane (or use
  closest-point distance to the sector footprint) for both priority
  and LOD thresholds; keep Y only if a genuine 3D distance is wanted,
  and then set LOD thresholds accordingly.

### M7 — Medium — RSC7 `bounded_entry_count` bounds iterations, not output memory (duplicate-pointer amplification)

- **Where:** `crates/asset/src/rsc7.rs:853-856` (bound),
  882-894 (entry loop), 934-946 (`parse_geometry` copies vertex/index
  slices with `to_vec()`).
- **Evidence:** the bound caps the loop at `system.len()/8` entries,
  but every entry may legally point at the *same* geometry. A crafted
  resource with a 64 KiB system segment (8192 entries, highly
  compressible) whose entries all reference one geometry with a
  ~2 MiB graphics slice retained per entry produces multi-GiB of
  live `Vec` copies in `submeshes` from a small compressed input —
  the decompression cap (256 MiB, line 1060) does not bound this
  expansion because it happens after decompression, per entry. The
  CPU-spin half of the original issue is fixed; the memory half is
  not.
- **Minimal fix:** deduplicate geometry pointers within an LOD tier,
  and/or enforce a total copied-bytes budget across the tier (stop /
  truncate once the budget is exceeded) in addition to the entry cap.

### L1 — Low — `with_direction` component-wise fallback invents a forward component

- **Where:** `crates/render/src/light.rs:32-38,91-99`
  (`Vec3::FORWARD` is `(0,0,1)`, `crates/math/src/vec.rs:89`).
- **Evidence:** non-finite components are replaced individually from
  `FORWARD`, so `(1.0, NaN, 0.0)` becomes `(1,0,1)` → normalised
  `(0.707, 0, 0.707)`: a spurious +Z tilt instead of a clean fallback.
  Only the all-degenerate cases in the tests look right.
- **Minimal fix:** if any component is non-finite, substitute the
  whole vector with `FORWARD` before normalising (position's
  per-component zeroing at line 85 is fine and can stay).

### L2 — Low — `safe_normalize` length thresholds reject valid tiny/huge vectors

- **Where:** `crates/render/src/pbr_pipeline.rs:58-61,167-170`.
- **Evidence:** `(len > 1e-6 && len < 1e30)` — a model scaled by 1e-7
  (miniature/centimetre-unit content) gives every transformed normal
  length 1e-7, so *all* normals are replaced by the fallback (up) and
  lighting is uniformly wrong; conversely `length()` of ~1e20-scale
  components overflows to `inf` in f32 and also falls back. The guard
  trades the old `normalize(0)` undefined case for a scale-dependent
  wrong-result case.
- **Minimal fix:** reject only zero/non-finite lengths
  (`len > 0.0 && len == len && len < 1.0/0.0`-style check, or compare
  against `3.4028235e38`), so any finite non-zero vector normalises;
  GLSL division by a tiny-but-non-zero length is well-defined.

### L3 — Low — No incumbency/hysteresis in streamer eviction: cutoff sectors thrash load/unload

- **Where:** `crates/asset/src/smart_streamer.rs:204-224` (sort key is
  priority only; residents get no advantage).
- **Evidence:** two sectors straddling the budget cutoff swap order
  whenever the camera's forward rotates by ε (mouse jitter) or moves
  by ε, so `update` alternately returns the same sector in `to_load`
  and `to_unload` on successive frames — forcing callers to load and
  discard geometry every frame. The idempotence test (lines 254-269)
  only covers an exactly stationary camera/forward.
- **Minimal fix:** give incumbent residents a small priority bonus
  (e.g. ×1.1–1.25) or evict a resident only when a challenger beats
  it by a margin; keep the deterministic tie-break.

### L4 — Low — RSC7 `to_indices` padding heuristic misreads padded u16 buffers as u32

- **Where:** `crates/asset/src/rsc7.rs:539-553`.
- **Evidence:** the width inference prefers u32 whenever
  `len >= 4 * count`. A manually constructed pub geometry with
  u16 indices plus padding — e.g. `index_count = 2`, buffer =
  `u16[7, 9]` followed by 8 pad bytes (12 bytes) — is read as u32:
  `[0x00090007, 0]` instead of `[7, 9]`. Parser-produced buffers are
  exact-length (`parse_geometry` slices exactly `2 * count`, line
  942), so impact is limited to pub-field/manual producers; the
  resulting bogus indices are also not range-checked against
  `vertex_count`.
- **Minimal fix:** drop the "widest that fits" fallbacks and require
  an exact length match (2× or 4×), returning empty otherwise; or
  carry an explicit element-width field set by the parser. Optionally
  filter/clamp indices `>= vertex_count`.

### L5 — Low — Baseline wrap fix cannot represent jumps ≥ 2^31 ticks; raw-tick API invites plain `<` comparisons

- **Where:** `crates/net/src/snapshot.rs:306-330` (comparison +
  record), 332-342 (`get`/`latest`/`oldest_tick` expose raw ticks).
- **Evidence:** `tick_is_newer(t, p)` is false for
  `t - p ∈ [2^31, 2^32)` by construction (serial ambiguity). If a
  `BaselineHistory` is reused after an idle gap of ≥ 2^31 ticks
  (~414 days at 60 ticks/s, but arbitrary for tick sources that are
  timestamps/counters that jump), or across a server restart that
  resets tick to 0 while the last retained tick is < 2^31, every
  subsequent record is rejected and the history freezes at its last
  pre-jump snapshot. Also, after a wrap `oldest_tick()` returns e.g.
  `u32::MAX - 2` while `latest()` is `1`; any caller comparing these
  with plain `<` reintroduces the bug the commit fixed — there is no
  public wrap-aware comparison/age helper.
- **Minimal fix:** document that a history must be recreated on
  session/tick-source reset (and record at least every 2^31 ticks),
  and/or expose `tick_is_newer`-based helpers (`is_newer`,
  `age_of`) so callers need no raw comparisons. No in-tree production
  caller exists today.

### L6 — Low — Cursor-hide coalescing bool is process-wide per window, but `ShowCursor`'s counter is thread-local

- **Where:** `crates/platform/src/window.rs:358` (`cursor_hidden:
  AtomicBool`), 1051-1071; `Drop` restore at 1315-1321.
- **Evidence:** Win32's `ShowCursor` display counter became
  thread-local state in Win32 (Raymond Chen, "What was the ShowCursor
  function intended to be used for?", Microsoft Old New Thing,
  2009-12-17), while `cursor_hidden` is shared across threads via the
  `Sync` `&self` API. Sequence: thread A `set_cursor_visible(false)`
  (A counter −1, bool = true); thread B `set_cursor_visible(false)`
  returns early (bool already true) but B's counter is untouched, so
  the cursor stays visible for B's windows; B then
  `set_cursor_visible(true)` increments B's counter (+1) while A
  remains hidden — bool and both counters now disagree, and `Drop`
  on a third thread balances a fourth counter. Same-thread use (the
  only in-tree pattern, and the new test) is correct.
- **Minimal fix:** key the coalescing state by thread (e.g. store the
  creating/owning `ThreadId` and only manipulate `ShowCursor` there,
  or a `Mutex<HashMap<ThreadId, bool>>`), or document/assert
  creator-thread-only use alongside M1's thread-affinity fix.

## Verified sound (no finding)

- **Render:** `Light` builder sanitizers behave as documented for
  builder-constructed lights (`light.rs` tests pass); PBR vertex/
  fragment interfaces validate, point-light loop is capped, shadow
  range test rejects NaN/`w ≈ 0`, `finite_hdr` keeps ACES finite for
  finite inputs (`pbr_pipeline` tests pass, subject to M4/M5/L2).
- **Asset:** streamer budget, teleport unload, prune, non-finite
  camera no-op, scan-radius bound, and RSC7 null-pointer/length/
  count/decompression-cap fixes all behave as claimed and their 31
  new tests pass (subject to M6/M7/L3/L4 residuals).
- **Net:** f64 interest/replication distances fix the f32-overflow
  admission/order bug at 1e20-scale coordinates; zero `max_entities`
  now replicates nothing as documented; `Delta::to_bytes` refuses
  oversized sections before reserving; step-by-step tick wrap works
  (subject to L5).
- **Platform:** same-thread context preservation across
  `set_vsync`/`get_swap_interval`/`Drop`, cursor hide/show balance on
  one thread, never-captured release guard, class-registration
  `ERROR_CLASS_ALREADY_EXISTS` handling, DIB extent rejection,
  display-list panic guard, matrix-array and sub-list bounds all
  verified by their new tests (subject to H1/M1/M2/L6 residuals).

## Verification (targeted runs only; no workspace-wide build)

All commands were `cargo test -p <crate> --lib <filter>` at HEAD
`3da867a`:

- `ow-render pbr_pipeline` — 5 passed; `ow-render light::` — 3 passed.
- `ow-asset smart_streamer` — 12 passed; `ow-asset rsc7::` — 19 passed.
- `ow-net snapshot::` — 17 passed; `ow-net interest::` — 5 passed;
  `ow-net replication::` — 8 passed (includes
  `baseline_history_survives_tick_wrap`).
- `ow-platform test_library` — 1 passed;
  `test_cursor_visibility_is_balanced` — 1 passed;
  `test_context_ownership_is_preserved_across_vsync_and_drop` —
  1 passed; `test_uncaptured_window_does_not_release_another_windows_capture`
  — 1 passed; `test_display_list_compilation_closes_on_panic` —
  1 passed.

**External failures: none observed in these targeted runs.** No
workspace-wide suite was run (per instructions), so nothing is claimed
about targets outside the filters above; the findings are residual
defects in the reviewed diffs that the new tests do not cover, as
detailed per finding.
