# Adversarial QA — math / platform (merge `ee7b138`)

Scope: the `ow-math` and `ow-platform` changes in commit `ee7b138`
("matrix inverse, euler conversion, vector ops; atomic writes, stopwatch and a
parallel_for deadlock fix"). Verified `git diff ee7b138..HEAD -- crates/math
crates/platform` is empty, so the reviewed code is the current HEAD code for
those crates.

Method: read the merged code in full, ran the shipped test suites, and ran
throwaway probe binaries (outside the repo) exercising the cases the shipped
tests do not: extreme scales, near-singular matrices, non-finite inputs,
gimbal-lock neighbourhoods, non-unit/zero vectors, concurrent atomic writers,
predictable temp names, long filenames, stopwatch lap accounting, and
`parallel_for` under saturation, indirect (spawned-thread) nesting and panics —
the last three behind a 5 s watchdog that exits the probe process on a hang.

Shipped suites: `cargo test -p ow-math -p ow-platform` — **35/35 math and
50/50 platform pass.** Everything below is about behaviour those suites do not
cover. Severity: **High** = hang / wrong result on plausible input;
**Medium** = wrong result on edge input or a claim the code does not keep;
**Low** = surprising semantics, documentation gap, or precision loss.

---

## High

### F1. `parallel_for` deadlocks on a saturated pool despite "the caller helps"

- Where: `crates/platform/src/thread.rs:197-235` (docs at `:3-6`, `:177-178`
  claim "so a nested call can never deadlock the pool" / "The caller helps, so
  nested calls cannot deadlock").
- Evidence: `remaining` is initialised to `worker_count` and the caller waits
  for it to reach 0 (`:231-235`). That requires every queued helper *job to be
  scheduled*, even after the caller has personally processed every index
  (`:223-229`). Probe `parallel-saturated`: 1-worker pool busy with a job that
  spins on a flag the main thread sets *after* `parallel_for` returns.
  `parallel_for(64, …)` never returned (watchdog, >5 s, process exited 2),
  although the caller alone could have done all 64 items — the queued helper
  sits behind the blocking job forever. The same failure needs no nesting at
  all: any pool whose workers are all occupied by jobs that (transitively)
  wait for the caller of `parallel_for`.
- Fix: wait for *work completion*, not for helper scheduling. Count completed
  items (increment a `done` counter after each `f(i)`); return when
  `done == count`. Helpers that run late then observe `next >= count`, exit,
  and decrement a counter nobody is waiting on — safe because they own `Arc`s
  to `f`/`next`. This also fixes F2.

### F2. The deadlock fix does not cover nesting via a spawned thread

- Where: `crates/platform/src/thread.rs:16-38` (thread-local flags
  `IN_PARALLEL_FOR` / `IS_POOL_WORKER`).
- Evidence: the flags do not propagate to threads a worker spawns. Probe
  `parallel-spawned-from-worker`: sole worker of a 1-worker pool spawns a
  thread, the spawned thread calls `parallel_for(32, …)` and the worker joins
  it. The spawned thread has both flags `false`, so it takes the top-level
  path: queues a helper (which can only run on the worker blocked in `join`),
  helps all 32 items itself, then hangs >5 s waiting for that helper (F1
  mechanism). The *direct* cases the shipped regression test covers all pass
  (see Passes), but `ParallelScope` is only a thread-local fast path, not a
  correctness mechanism.
- Fix: the F1 fix (return when the work is done, irrespective of helpers)
  removes the dependence on scheduling and fixes this ordering. Keep the
  thread-local path purely as an optimisation. Document that callers helped by
  spawned threads rely on item completion, not on pool availability.

### F3. A panic in any job permanently hangs waiters and bricks the pool

- Where: `crates/platform/src/thread.rs:124-127` (worker loop calls `job()`
  with no `catch_unwind`), `:161-175` (`submit` signals completion only after
  `f()` returns), `:203-218` (helper decrements `remaining` only after its
  loop finishes normally), `:157` (`execute` unwraps the channel send).
- Evidence (all watchdog-confirmed, >5 s hangs):
  - `parallel-panic-helper`: an item panicking on a helper thread unwinds
    straight past the `remaining` decrement and kills the worker thread.
    `parallel_for` itself never returns, and the pool has permanently lost a
    worker.
  - `parallel-panic-submit`: a panicking submitted job never calls
    `signal.complete()`, so `JobHandle::wait()` hangs forever — and the sole
    worker is dead.
  - `parallel-worker-death-execute`: after a panicking `execute` job kills
    the only worker, a later `submit` *panics* in the caller
    (`send(..).unwrap()` — receiver dropped) instead of running. Pool bricked.
  - `parallel-panic-caller`: panicking inside `f` on the calling thread, then
    reusing the pool, hangs on the second call (dead worker never runs its
    queued helper).
- Fix: (1) wrap the decrement / `signal.complete()` in RAII guards whose
  `Drop` runs during unwinding; (2) `catch_unwind` around `job()` in the
  worker loop so a bad job cannot kill the worker; (3) decide and document
  panic propagation (e.g. resume the unwind in the `parallel_for` caller
  after signalling, or store the payload in `JobHandle`). At minimum, a panic
  must never convert into a silent hang or a permanently smaller pool.

---

## Medium

### F4. `Mat4::inverse` singularity test is absolute, so verdicts depend on scale

- Where: `crates/math/src/mat.rs:180`
  (`if a[pivot][col].abs() < 1e-12 { return None; }`); doc claim at `:153-157`.
- Evidence (probe, all exactly representable cases):
  - `diag(1e-13, 1e-13, 1e-13, 1e-13)` → `None`, `diag(1e-20, …)` → `None`,
    although these are well-conditioned scalar multiples of `I` with exact
    f32 inverses (`1e8·I` case passes and is exact).
  - `diag(1e20, 1e-20, 1, 1)` → `None`, although its inverse
    `diag(1e-20, 1e20, 1, 1)` is exactly representable and `A·A⁻¹ = I` exactly.
    The second pivot (`1e-20`) trips the absolute threshold.
  - The *same* near-singular matrix (2×2 block with δ=1e-6, condition ≈1e6)
    scaled by `1e-8` → `None`; scaled by `1` → `Some`; scaled by `1e8` →
    `Some` with f32 product error 6.25e-2. Identical conditioning, three
    verdicts — the threshold measures magnitude, not singularity.
- Fix: make the test relative: e.g. equilibrate rows (scaled partial
  pivoting) and compare each pivot against its row scale, or compare against
  `max_abs_entry · ε` with `ε` appropriate for f64 elimination. Add
  scale-invariance tests (`1e±20·I`, mixed-magnitude diagonals).

### F5. `Mat4::inverse` returns `Some(garbage)` for non-finite input

- Where: `crates/math/src/mat.rs:158-215`. There is no finiteness check;
  `abs() < 1e-12` is `false` for NaN, and NaN comparisons in pivot selection
  (`:175-179`) silently keep the current pivot.
- Evidence:
  - Identity with `m[6] = NaN` → `Some` inverse whose third row/column are
    NaN; `A·A⁻¹` is all-NaN.
  - `diag(inf, 1, 1, 1)` → `Some(diag(0, 1, 1, 1))`; product has NaN diagonal.
  - Identity with `m[1] = inf` → `None`. Same class of input, opposite
    verdicts, both meaningless.
- Fix: reject non-finite inputs up front (any non-finite entry → `None`), and
  optionally verify the result is finite before returning `Some`.

### F6. `Quat::to_euler` loses ~1e-3 of rotation near (not at) the poles

- Where: `crates/math/src/quat.rs:53-68` — pitch from
  `asin(clamp(2(wy−zx)))`, `cos_pitch = sqrt(1−sin²)`, gimbal branch taken
  whenever `cos_pitch ≤ 1e-3` (`:59`).
- Evidence:
  - Exact poles are fine (matrix error 1.8e-7, both signs, many roll/yaw
    combos — see Passes).
  - At pitch `π/2 − 1e-3` (outside the lock, inside the threshold) the gimbal
    branch folds roll into yaw and the reconstruction matrix error is
    7.2e-4; at `π/2 − 1.1e-3` it drops to 4e-5 — a cliff at the threshold.
  - Broad sweep worst case: input `(π, −1.57, 0)` reconstructs with matrix
    error **1.64e-3**, ~100× worse than the 1e-5-class accuracy everywhere
    else. Two compounding causes: the gimbal approximation is only exact *at*
    the pole, and `sin_pitch` in f32 near ±1 quantises pitch coarsely
    (recovered pitch jumps `1.570796 → 1.570451`, a 3.5e-4 step).
- Fix: shrink the gimbal threshold to around f32 noise (≈1e-6) and/or derive
  cos(pitch) from the matrix diagonal elements instead of `sqrt(1−sin²)`.
  The normal branch's `atan2` pairs shrink together near the pole, so
  individual roll/yaw values get noisy there but the *combined* rotation —
  the documented contract — stays accurate.

### F7. `Quat::to_euler` on zero / NaN / inf / extreme-scale quaternions

- Where: `crates/math/src/quat.rs:48-49` delegates to
  `normalize()` at `:75-82`, which squares components in f32.
- Evidence (intended euler `(0.3, 0.7, −1.1)` unless noted):
  - Zero quat → `(0, 0, 0)`, i.e. silently reports identity for an invalid
    rotation (its reconstruction dot with the input is 0).
  - Any NaN component, `inf` component, or `from_euler(NaN, 0, 0)` →
    `(0.0, NaN, NaN)`: roll is forced to 0 by the gimbal branch because
    `NaN > 1e-3` is false (`:59`). Asymmetric garbage.
  - `q · 1e20` and `q · 1e30` → `(0, 0, 0)`: squared components overflow to
    `inf`, `length = inf`, every component divided by `inf` becomes 0.
  - `q · 1e-30` → `(0, 0, 0)`: squares underflow to 0, `length = 0`,
    `normalize()` returns the tiny quat unchanged, and all `atan2` arguments
    collapse to `atan2(0, 1) = 0`.
  - `q · 17` works correctly — only the overflow/underflow ends break.
- Fix: normalise robustly (scale by the largest absolute component before
  computing the length, as in a hypot-based norm) so any finite non-zero quat
  works at any scale; decide and document the zero/non-finite contract
  (identity is defensible, a NaN tuple is not). This is the same overflow
  pattern as F9.

### F8. `Vec3::refract` invents rays for zero/non-unit inputs and invalid `eta`

- Where: `crates/math/src/vec.rs:134-142`. The formula itself is exactly
  GLSL's and is correct for unit incident/normal (see Passes), but unlike
  `reflect` (`:121-124`) and `project_on_plane` (`:144-145`) the doc never
  states a unit-length precondition, and there is no degenerate-input guard.
  Also `k < 0.0` (`:137`) is false when `k` is NaN, so NaN propagates instead
  of taking the TIR branch.
- Evidence:
  - Zero incident, `eta=0.5` → `(0, −0.866, 0)`: a zero ray refracts into a
    0.866-long ray along `−normal`. `eta=0` → `−normal` (unit) for *any*
    incident. A zero ray spawning a ray can poison tracing loops.
  - Zero normal, `eta=0.5` → `0.5 · incident` (length silently scaled).
  - Non-unit incident: straight-through `(0,−0.5,0)`, `eta=0.5` → length
    0.901 (should be 0.5); `(0,−2,0)` → 1.323. 45° non-unit `(1,−1,0)`,
    `eta=0.5` → `(0.5,−1,0)` (len 1.118) instead of the correctly scaled
    `(0.707,−1.323)`. Non-unit normal `(0,2,0)` → length 1.146 instead of 1.
  - `eta = NaN` or `inf`, or NaN incident → all-NaN result (not ZERO).
  - Incident pointing away from the surface (dot > 0) returns `−normal`
    style garbage rather than anything defensible — GLSL leaves this
    undefined too, but the Rust doc does not exclude it.
- Fix: state the GLSL preconditions explicitly (unit incident, unit normal
  opposing the incident, finite `eta > 0`) *and* guard the cheap wins:
  zero-length incident → `ZERO`; treat `!(k >= 0.0)` (covers NaN) as TIR.
  Optionally normalise copies of incident/normal internally — decide per API
  philosophy and document.

### F9. `Vec3::clamp_length` zeroes huge vectors and ignores tiny ones

- Where: `crates/math/src/vec.rs:153-161`, root cause `length_squared`
  (`:92-94`) computed in f32.
- Evidence:
  - `(1e30, 0, 0).clamp_length(2)` → `(0,0,0)` instead of `(2,0,0)`;
    `(1e20, 1e20, 0)` likewise. Any component ≳1.84e19 overflows the square
    to `inf`, `max/inf = 0`, and the vector is annihilated. `(1e19,0,0)`
    still works, confirming the overflow threshold.
  - `(1e-30, 0, 0).clamp_length(0)` → unchanged `(1e-30,0,0)`: the squared
    length underflows to 0, the `length_squared > 0` guard (`:156`) skips
    clamping.
  - `(inf,0,0).clamp_length(2)` → `(NaN,0,0)` (`inf · 0`). NaN `max`
    happens to behave as 0 only because `f32::max(NaN, 0) = 0` — undocumented.
- Fix: compute the length scale-safely (f64 `hypot`, or max-component
  scaling) and compare/scale in that domain. This one change fixes the
  overflow, underflow, and `inf` cases (non-finite vectors can then be
  handled explicitly if desired).

### F10. Atomic-write temp files are predictable and clobber pre-existing files

- Where: `crates/platform/src/filesystem.rs:202-211` (name =
  `<file>.<pid>.<counter>.tmp`, counter starting at 0 per process) and
  `:179` (`File::create`, which truncates an existing file and follows
  symlinks).
- Evidence:
  - Probe `fs-predictable-tmp`: pre-created `victim.txt.<pid>.0.tmp` with
    sentinel content in the target directory; the first atomic write to
    `victim.txt` consumed it — after the call the predicted file no longer
    exists (it was truncated, written, and renamed away). Any stray file
    matching the pattern in a shared directory is destroyed, and on POSIX a
    pre-planted symlink at the predicted path would redirect the write
    (symlink creation needs privilege on this Windows host — error 1314 —
    so that half is code inspection: `File::create` follows symlinks).
  - Pre-creating a *directory* at `victim2.txt.<pid>.1.tmp` makes the write
    fail with `PermissionDenied`, leaves the directory behind (cleanup at
    `:185-187` uses `remove_file`, which cannot remove it, and ignores the
    error), and the target is never written. Availability depends on an
    attacker/stray squatting one predictable name.
- Fix: open the temp with `create_new(true)` (O_EXCL) and retry with the
  next counter/random suffix on `AlreadyExists`; use an unguessable suffix
  component. `create_new` also closes the symlink-following hole.

### F11. Atomic write fails for 244–255-char filenames that direct write accepts

- Where: `crates/platform/src/filesystem.rs:205-210` — the suffix
  `".<pid>.<id>.tmp"` is appended to the full file name.
- Evidence (probe in a short cwd, `C:\q`, isolating the component limit from
  `MAX_PATH`): component lengths 200/240/242/243 → atomic OK; **244–255 →
  direct `fs::write` OK but `write_bytes_atomic` Err(123, InvalidFilename)**
  because the temp component exceeds NTFS's 255 limit; 256 fails both.
  (In a deep directory the same call fails even earlier via `MAX_PATH`, but
  that affects direct writes too — the 244–255 band is atomic-only.)
- Fix: use a fixed-length temp name that does not extend the target name
  (e.g. `.ferge-tmp-<pid>-<counter>` in the same directory; the global
  counter already guarantees uniqueness within the process).

### F12. "Crash-safe" atomic write does not sync the directory — power-loss claim overstated

- Where: `crates/platform/src/filesystem.rs:169-189`, doc at `:169-174`
  ("an interrupted write can never leave a half-written file").
- Evidence: the temp file is `sync_all()`ed (`:181`) and then renamed
  (`:183`), but the parent directory is never synced. For a *process* crash
  the claim holds (probe: readers never saw torn content, see Passes). After
  a *power loss*, however, the rename itself is not guaranteed durable on
  filesystems that need a directory sync (POSIX); on Windows the metadata
  journal usually saves you but nothing in the code asks for it. The comment
  promises more than the code buys.
- Fix: sync the parent directory after the rename where the platform allows
  (Unix: open dir + `sync_all`; Windows: `FlushFileBuffers` on a directory
  handle), or soften the doc to "process-interruption-safe" and say so
  explicitly.

---

## Low

### F13. Atomic rename silently changes file identity semantics (undocumented)

- Where: `crates/platform/src/filesystem.rs:175-189` (doc `:169-174` says
  nothing about this).
- Evidence:
  - Hardlink: after atomic write, `orig.txt` = "v2" but the other hardlink
    still reads "v1" — the link is broken (inherent to rename-replace).
  - Open handles keep the old inode: an open reader still saw `"before"`
    after the path became `"after"`; writes through a still-open
    read-write handle after an atomic replace are silently lost (path kept
    the atomic content). Correct POSIX-style behaviour, but invisible to
    callers.
  - Read-only target: on Windows the rename fails with `PermissionDenied`
    and the old content is preserved (good); on POSIX the same call would
    succeed and drop the read-only bit — platform divergence worth a doc
    line. Likewise the replacement file always gets fresh default
    permissions/ACLs; the target's are not carried over.
- Fix: document these semantics in the doc comment; optionally copy the
  existing target's permissions onto the temp file before renaming.

### F14. `Stopwatch::lap` loses time between the two clock reads

- Where: `crates/platform/src/time.rs:134-141`.
- Evidence: `lap()` calls `elapsed()` (clock read #1, `:135`) and then takes
  a *second* `Instant::now()` for the new lap start (`:138`). The interval
  between the two reads is counted in neither lap. Probe: 100 000 tight
  laps sum to 4.635 ms while wall time is 8.980 ms — **4.345 ms (48 %)
  lost, ≈43 ns per lap**. Absolute error is tiny, but it is a systematic
  undercount aimed exactly at the profiling use case in the doc (`:58-62`).
- Fix: capture one `now` and derive both the lap duration and the new start
  from it.

### F15. `Stopwatch::lap` on a stopped stopwatch drains the banked time

- Where: `crates/platform/src/time.rs:132-141`.
- Evidence: probe — stopwatch stopped with 3.74 ms banked: `lap()` returns
  3.74 ms and `elapsed()` becomes 0; a second `lap()` returns 0. The doc
  says lap "keeps the running/stopped state" (true), but that a stopped
  `lap()` *consumes* the accumulated time — and that a later `start()` then
  resumes from zero rather than from the banked value — is nowhere stated.
- Fix: document the semantics explicitly (lap = "return total since last
  lap/reset and clear, keeping run state"), or make lap on a stopped
  stopwatch a pure read. Either is defensible; silence is not.

### F16. `reflect` / `project_on_plane` silently wrong for non-unit or zero normals

- Where: `crates/math/src/vec.rs:125-127`, `:146-148`. Both docs *do* state
  the normal must be normalised (`:123-124`, `:145`), so this is a
  precondition-enforcement gap, not incorrect math — but the failure is
  silent and large.
- Evidence: unit incident reflected about `2·UP` → length 5.0 instead of 1.0;
  about `0.5·UP` → 0.79. `(1,2,3).project_on_plane(2·UP)` → `(1,−6,3)`,
  whose dot with `UP` is −6 (nowhere near the plane). Zero normal: reflect
  returns the incident unchanged, project returns the vector unchanged —
  both pretend a plane exists. Zero incident vector is fine (`ZERO`).
  NaN inputs propagate NaN (acceptable, but note `refract`'s NaN handling
  differs, F8).
- Fix: cheapest is a `debug_assert` on unit length; normalising internally
  costs a sqrt+divide per call and changes the API's performance contract —
  pick one and note it in the doc.

### F17. `transform_point` vs `Mat4 * Vec4` consistency is affine-only; `w = 0` is silently undivided

- Where: `crates/math/src/mat.rs:227-238` vs `:266-276`.
- Evidence:
  - Affine/ortho matrices: identical results bit-for-bit in probes (this is
    what the shipped test at `mat.rs:405-412` covers). ✔
  - Projective matrices necessarily differ by the perspective divide:
    perspective probe point `(1,2,3)` → `transform_point` `(−0.407, −1.220,
    1.069)` vs `Vec4` xyz `(1.220, 3.661, −3.206)`, `w = −3`. That is the
    conventional contract, but the shipped test name
    (`matrix_vector_product_matches_transform_point`) invites generalising
    it — it does not hold outside affine `w=1`.
  - `w == 0` falls through to returning the un-divided xyz (`:233-237`):
    a point on the camera plane (perspective `z=0`) returns finite garbage
    `(1,2,0)` instead of ∞/NaN. `w = NaN` divides (NaN ≠ 0,1) giving
    `(NaN,NaN,NaN)` while `Mat4*Vec4` keeps finite xyz — the two paths
    disagree even on NaN-ness.
- Fix: document that `transform_point` performs the divide and that `w=0`
  is undefined/returned undivided deliberately; consider dividing whenever
  `w != 1.0` (including 0 → inf/NaN, matching IEEE) and letting callers
  guard. Rename/qualify the shipped test to the affine case.

### F18. `parallel_for` nesting detection is global across pools (perf surprise)

- Where: `crates/platform/src/thread.rs:16-24` — the thread-locals are not
  keyed by pool (the pool has no id; `ThreadPool` at `:67-71`).
- Evidence: probe `parallel-cross-pool` completes correctly, but by code
  inspection a worker of pool A calling `B.parallel_for` takes the inline
  sequential path (`:189-194`) and never uses B's workers — the flag is
  "inside *a* pool", not "inside *this* pool". Correctness is preserved;
  worst case is silent serialisation of work submitted to a second pool.
- Fix: acceptable as-is if documented; a per-pool marker (e.g. a pool id
  stored thread-locally as a small stack) would restore cross-pool
  parallelism without reintroducing deadlock (B's helpers are independent
  of A's saturated workers, and F1's fix covers the scheduling corner).

### F19. Pool drop does not join or drain workers

- Where: `crates/platform/src/thread.rs:68` (`_workers` handles never
  joined), `:239-243` (empty `Drop`).
- Evidence: dropping a `ThreadPool` detaches the worker threads; queued
  jobs keep running after the drop until the queue drains and the dropped
  sender lets them exit. Nothing synchronises "pool is gone" with "work is
  finished" for `execute` jobs (submitted handles still work via their
  `Arc<JobDone>`). Mostly benign for an engine pool, but a test or shutdown
  path that drops the pool and immediately asserts quiescence will flake.
- Fix: join the workers in `Drop` (after the sender is dropped), or document
  the detached semantics on the type.

---

## Passes (verified by probe, not just shipped tests)

- **Mat4 inverse (well-scaled):** 500 random matrices with no diagonal
  dominance: worst `|A·A⁻¹ − I|` = 7.4e-5 in f64-from-f32 arithmetic (f32
  storage floor); shipped diagonal-dominant randoms pass at 1e-4.
  `1e8·I`, `1e20·I`, `1e30·I` invert exactly. Perspective inverse round-trips
  points through `transform_point` to 2.1e-6. The f64 elimination itself is
  sound — F4/F5 are about the acceptance test and input validation, not the
  arithmetic.
- **Quat euler (in-range):** 2000 random in-range triples: worst angle
  error 6.0e-7. Exact poles (±π/2, several roll/yaw pairs) reconstruct to
  1.8e-7. Wrap-around (`roll = π+0.1`, `roll = 7`) and out-of-range pitch
  (`2.0`, `3.0`, `π`) reconstruct the *matrix* to ~1e-7 with canonicalised
  angles — correct, since angle-for-angle identity is mathematically
  impossible outside `[−π,π]×[−π/2,π/2]` and at the poles; the doc's
  "reconstructs the original rotation" wording is the right contract and it
  holds except in the F6 neighbourhood. Negated quats give identical eulers.
- **Vec3 (unit inputs, the documented GLSL domain):** reflect preserves
  length and is involutive; refract matches Snell's law exactly (η=2/3 at
  45° → sin θ = 0.47140452, length 1.0); TIR returns `ZERO`; the TIR
  boundary `k=0` returns the grazing ray `(1,0,0)`; η=1 preserves direction.
  `project_on_plane` with a unit normal drops exactly the normal component.
  `clamp_length` basic cases (shrink-only, zero vector, negative max → 0)
  all correct.
- **FileSystem atomic write (concurrency & cleanup):** 8 writer threads ×
  60 alternating 8 KiB/16 KiB payloads with a continuous reader: 3551 reads,
  **0 torn reads, 0 read errors, 0 leftover temp files**, final content is
  exactly one complete payload. Unique temp names (pid + atomic counter)
  work across threads; rename-over-existing works on Windows. Missing
  parent and parent-is-a-file error cleanly (no panic, no temp litter, no
  parent creation — matching the doc). Unicode/space/hidden/multi-extension
  names round-trip. Empty/`"."`/`".."`/root paths error instead of
  panicking. Rename-over-directory failure cleanup is covered by the
  shipped test and re-verified.
- **Stopwatch:** 200 000 successive `elapsed()` calls while running — zero
  decreases (monotonic ✔). Start/stop are idempotent, stopped time is
  frozen exactly, resume accumulates, `reset` stops+clears as documented,
  `restart` works, clone divergence is the expected independent copy.
- **parallel_for (the shipped regression shape):** direct call from a
  submitted job on a 1-worker pool ✔; from a `new(0)` (clamped-to-1) pool ✔;
  nested inside `f` on 1- and 2-worker pools ✔; count=0 no-op ✔; repeated
  calls (20 × 1000 items) sum exactly with each index processed once ✔;
  worker-inline fallback preserves index order ✔. Top-level completion
  order is *not* guaranteed (assignment is by increasing `fetch_add`, but
  completion can reorder) — no doc promises otherwise.

## Suggested order of work

1. F3 (panic-safety guards + worker `catch_unwind`) and F1/F2 (wait on work
   completion, not helper scheduling) — these three turn the pool's failure
   mode from "silent hang" into "result or panic", and are small.
2. F4 + F5 (relative pivot threshold, finite-input rejection) — a few lines,
   plus scale-invariance tests.
3. F10 + F11 (temp naming: `create_new` + fixed-length temp stem) — one
   function, `atomic_temp_path` plus the open call.
4. F6/F7/F9 (robust normalisation in `to_euler`/`normalize`,
   hypot-based `clamp_length`) and F8's zero/NaN guards.
5. Doc fixes: F12 (durability wording), F13 (rename semantics), F15
   (stopped-lap semantics), F16/F17 (preconditions and `w=0`), F18/F19.
