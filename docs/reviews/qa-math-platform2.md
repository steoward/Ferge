# Adversarial QA — second math/platform fix round (`88a10d6`)

Scope: commit `88a10d6ba411ca80ddecbd4a5baabd246456cb62` ("scale-safe inverse
and vector ops, robust euler conversion, panic-safe thread pool and hardened
atomic writes") in `crates/math` + `crates/platform`
(`mat.rs`, `quat.rs`, `vec.rs`, `filesystem.rs`, `thread.rs`, `time.rs`).
Adjacently reviewed, because `EngineSettings::save` is the atomic writer's
consumer and `audio.master_volume` is the master-bus input: the settings
changes in `daca298` (`settings.rs` BOM / duplicate handling).

Method: read the round-1 report (`docs/reviews/qa-math-platform.md`), the
`88a10d6` diff, and current HEAD code in full; re-ran the shipped suites;
ran a throwaway probe binary outside the repo
(`%TEMP%\opencode\qa2probe`, path-depending on `ow-math`/`ow-platform`) with
watchdog timeouts for every hang case. No repo source was modified.

Shipped suites: `cargo test -p ow-math -p ow-platform` →
**ow-math 43 passed, ow-platform 68 passed (111 total), 0 failed.**

Severity: **High** = hang on a plausible pattern; **Medium** = wrong result
on edge input or a documented promise the code does not keep;
**Low** = surprising semantics / documentation / test gap.

---

## High

### F1. Dropping the last `Arc<ThreadPool>` on its own worker deadlocks in `Drop` (self-join)

- Where: `crates/platform/src/thread.rs:366-375` (`Drop` takes the sender,
  then `worker.join()` for every worker), workers at `:83-87,226-242`.
  The pattern is invited by the crate's own tests, which capture
  `Arc<ThreadPool>` clones into jobs (`thread.rs:421,468,582`).
- Evidence (probe `drop-on-worker`, 4 s watchdog, exit 2):
  1-worker pool; a submitted job waits until the spawning thread has dropped
  its `Arc`, then drops the job's captured `Arc` — i.e. the last reference —
  **on the worker thread**. `ThreadPool::drop` runs there, closes the
  channel, and joins every worker including itself. The worker-side signal
  sent *after* `drop(inner)` returned never arrived: `DEADLOCK (>4s)`.
  (First probe iteration reported a spurious PASS because the completion
  signal came from the wrong thread; the corrected probe signals only from
  the worker after the drop returns. The deadlock is real.)
  Reachability: any fire-and-forget `execute`/`submit` job that captures
  `Arc<ThreadPool>` (the documented way to submit follow-up work) whose
  outer `Arc` is dropped without waiting for the handle. The worker then
  wedges forever inside drop, its queued jobs never run, and process exit
  may be the only thing masking it.
- Fix: record each worker's `ThreadId` at spawn; in `Drop`, join all workers
  **except** the current thread (drop its `JoinHandle` to detach — the
  channel is already closed, so it will drain and exit after the current
  job). Add a watchdog regression test in exactly the probe shape.

## Medium

### F2. `parallel_for` inline fast path skips all remaining items when an item panics

- Where: `crates/platform/src/thread.rs:320-325` (nested/worker fast path is
  a bare `for i in 0..count { f(i); }`), against the promises at
  `:17-20` ("`parallel_for` finishes all items before re-raising") and
  `:307-310` ("every index still runs exactly once").
- Evidence (probe `nested-panic`):
  - Outer top-level `parallel_for(1, …)` whose item calls an inner
    `parallel_for(10, …)` panicking at `i==3`: `inner_items_ran=4` —
    items 4..9 never ran; the panic propagated immediately.
  - Submitted job on a 1-worker pool calling `parallel_for(10, …)` with the
    same panic: `items_ran=4` again (worker fast path), and the panic is
    delivered via the handle.
  - Contrast, top-level path is now correct: probe `all-panic-top`
    (every item panics) → `items_ran=16/16`, first panic re-raised.
  So the panic-isolation fix landed in the top-level path (`run_item` +
  `Completion`, `:210-215,349-362`) but not in the inline path — which is
  precisely the path taken by nested calls and by any call from a pool
  worker. Work silently disappears *and* the failure surfaces early.
- Fix: give the fast path the same semantics with a local `Completion`:
  `run_item` per index (it already catches and records), then
  `resume_unwind` the first panic after the loop. Add nested-panic and
  worker-panic counting tests.

### F3. `Mat4::inverse` rejection test conflates column scale with singularity — false-rejects representable inverses

- Where: `crates/math/src/mat.rs:181-205` — row scales are computed once
  over **all** entries of each row (including the translation column), and
  rejection is `best <= 1e-12` (`:191,203-205`) where `best` is a pivot
  relative to that original row scale. Scaled pivoting is a pivot-*choice*
  heuristic; round 2 turned it into a singularity *test*, and only rows are
  equilibrated, never columns.
- Evidence (probe `mat2`, reference inverse computed independently in f64;
  `eta` = componentwise backward error `|AB−I| / (|A||B| + I)`, ~1e-8–1e-9
  is the f32 storage floor):
  - Affine `translation(T).scale(S)`: `T=1e6, S=1e-6` → `None`, but the f64
    reference rounded to f32 has eta `3.3e-9` (a perfectly usable inverse).
    `T=1e9, S=1e-3` → `Some` (eta `1.1e-8`); `T=1e11, S=1e-3` → `None`
    (eta `6.8e-9`); `T=1e13, S=1` → `None`, eta `0` (inverse is exact:
    negated translation). Rejection boundary is `T/S ≳ 1e12` — the
    translation column inflates its row's scale by 1e12 over the
    scale/rotation columns.
  - Plausible composed transform `translation(1e9).rotate(…).scale(1e-6)`
    → `None` (eta of the good inverse `2.2e-8`); `T=1e6, S=1e-6` with
    rotation happened to pass.
  - Systematic sweep: 600 diagonally-dominant bases × row pow2 scales
    `2^±80` × column pow2 scales `2^±40` (3600 variants): **1199 rejected
    despite a good f32-representable inverse existing** (all examples were
    column-scaled variants; good-inverse eta ≈2e-8), 2401 accepted, and
    **zero garbage acceptances** (no `Some` with eta > 1e-3). Row-only
    scaling is fine: 2000 random matrices with row scales `10^±25` all
    `Some`, worst eta `5.3e-8`.
  - Caveat: these matrices are ill-conditioned in the normwise sense
    (cond ~1e24 for the `T=1e6,S=1e-6` case), so a normwise singularity
    verdict is defensible in the abstract — but the returned f32 inverse
    is componentwise excellent and exactly what transform/skeleton code
    (`mat.rs` consumers in `skeleton.rs`, `gta.rs`) needs; round 1's
    absolute threshold accepted all of these.
- Fix: equilibrate **both** sides before elimination — scale rows and
  columns to unit max (one or two Sinkhorn-style passes), run the
  elimination and the `1e-12` test on the equilibrated matrix, and unscale
  the inverse (`inv = Dc · Aeq⁻¹ · Dr`). Add tests: the `T×S` affine grid
  above and column-scaled random matrices.

## Low

### F4. `Mat4::inverse` doc overclaims scale-invariant verdicts at the f32 boundary

- Where: `crates/math/src/mat.rs:155-160` ("a matrix and its scalar
  multiple get the same verdict regardless of scale") vs the (correct)
  f32-finiteness check at `:235-238`.
- Evidence (probe): `1e-39·I` (subnormal input) → `None`, min-subnormal·I →
  `None`, while `5e-39·I` → `Some` (inv `2e38`) and `1·I` → `Some`. The
  inverse of `1e-39·I` (`1e39`) is simply not representable in f32, so
  `None` is right — but the unconditional doc claim is false.
- Fix: qualify the doc: "…the same verdict whenever the inverse is
  representable in f32".

### F5. `Quat::to_euler`: yaw not wrapped to `[-π, π]`, roll non-zero at poles, doc stale

- Where: `crates/math/src/quat.rs:45-47` (doc still promises "roll is
  reported as zero" at poles — the new algorithm at `:75-78` never does
  that) and `:78` (`delta + phi` returned unwrapped, range up to ±2π).
- Evidence (probe): exact pole `from_euler(0.8, π/2, −0.5).to_euler()` →
  `(π, π/2, −4.4415927)`; `(2.0, π/2, 1.0)` → `(π, π/2, −4.1415925)`.
  Pole sweep max |yaw| `4.99`, wide random sweep max |roll/yaw| `6.26`.
  Reconstruction is **not** broken (pole-sweep worst matrix error
  `3.6e-7`; see Passes) — the regression is canonical-range expectations:
  angle lerp/comparison/serialization/asserts that assume
  roll,yaw ∈ `[-π,π]` (which the old code returned) now see `−4.44`.
- Fix: wrap yaw with `atan2(sin, cos)` (or equivalent) before returning —
  reconstruction is unchanged — and correct the doc (drop the roll-zero
  claim; state the ranges actually guaranteed).

### F6. `Vec3::refract` is missing the unit-length debug asserts its siblings got — and its guards don't cover overflow

- Where: `crates/math/src/vec.rs:144-164` (refract: no `debug_assert`),
  vs `reflect` `:127-130` and `project_on_plane` `:171-174`, which gained
  exactly those asserts in this round. Doc `:136-143` says inputs "should
  be unit length" but nothing enforces or checks it.
- Evidence (debug probe): `reflect`/`project_on_plane` with a `2·UP`
  normal panic (`panicked=true`); `refract` with the same normal silently
  returns a wrong-length ray (straight-through → length `1.146`;
  `(0,−2,0)` incident → `1.323` instead of `0.5`-scaled). The round-2
  degenerate guards (`:145-155`) only check finiteness and
  `length_squared() != 0`: a huge non-unit incident
  `(0,−1e30,0)` vs `UP`, η=0.5 → `(NaN, −inf, NaN)` (the `k` discriminant
  overflows to `inf`, `0·inf` in the normal term), and a tiny incident
  `1e-25` returns `ZERO` because `length_squared()` underflows to 0
  (`1e-20` slips through the same check). All are precondition violations
  (non-unit), but they escape the "guards degenerate input" doc promise
  silently in release and without a debug panic that would have caught
  the caller's bug.
- Fix: add the same `debug_assert!` unit-length checks for both `self`
  and `normal` (tolerance as in `reflect`), and state in the doc that
  release behaviour for non-unit inputs is unspecified garbage.

### F7. `Vec3::refract` returns `ZERO` for straight-through rays at huge (but finite, positive) η

- Where: `crates/math/src/vec.rs:156-163` — the textbook form
  `I·η − N·(η·cosᵢ + √k)` cancels catastrophically when η·cosᵢ is huge.
- Evidence (probe): unit straight-through `(0,−1,0)` vs `UP` should return
  the incident for any η; instead η = `1e9, 1e12, 1e18, 1e20, 3e38` all →
  `(0,0,0)` (at η≥1e9 the `+√k = +1` is below the f32 spacing of `η·cosᵢ`;
  at η≥1e20 `η²` overflows and `inf·0` makes `k` NaN, which the new guard
  maps to `ZERO`). Real η (IOR ratios ≲ 3) is unaffected — hence Low.
- Fix: use the factored form `η·(I − N·cosᵢ) − N·√k` (exact cancellation
  removed: straight-through gives `I − N·cosᵢ = 0` exactly), evaluated in
  f64 where η² can overflow f32; add a huge-η straight-through test.

### F8. `JobHandle` panic is delivered to exactly one waiter — second `wait()` silently succeeds

- Where: `crates/platform/src/thread.rs:111-120` (`state.panic.take()`),
  `JobHandle` is `Clone` (`:130-133`).
- Evidence (probe `double-wait`): panicking submit; first `wait()` on a
  clone panics, second `wait()` on the original returns normally
  (`first=true, second=false, is_done=true`). With two *concurrent*
  waiters, which thread receives the panic is a lock race.
- Fix: document "the panic is delivered to the first waiter only", or
  store the panic message and re-raise a fresh payload on every `wait()`.

### F9. `JobHandle::wait` from a pool worker on a same-pool job deadlocks — no guard, no warning

- Where: `crates/platform/src/thread.rs:135-138` (unconditional condvar
  wait). `parallel_for` was protected against exactly this shape
  (worker/completion accounting), but `submit` + `wait` was not, and the
  docs (`:281-284`) don't warn.
- Evidence (probe `self-wait`, 3 s watchdog, exit 2): sole worker of a
  1-worker pool runs `let h = inner.submit(|| {}); h.wait();` → deadlock,
  since the queued job can only run on the waiting worker.
- Fix: document prominently that a pool worker must never `wait` on a
  handle for work queued to the same (saturated) pool; optionally
  `debug_assert!(!IS_POOL_WORKER || handle.is_done())` style detection
  with a clear message (cross-pool waiting from a worker is legitimate,
  so a hard panic would false-positive — document rather than assert).

### F10. Atomic-write leftover test checks the old temp suffix — it cannot fail anymore

- Where: `crates/platform/src/filesystem.rs:320-326` filters
  `extension() == "tmp"`, but the new temp names (`:255-259`,
  `.ferge-tmp-{pid}-{hash:016x}`) have no extension and are dot-hidden.
  The "no temporary files are left behind" assertion passes even if temps
  leak.
- Evidence (probe): after success, rename-over-directory failure, and an
  8-writer concurrency run, a prefix scan for `.ferge-tmp-` found **no**
  leftovers — the code is clean; the test is blind.
- Fix: filter on `file_name().starts_with(".ferge-tmp-")` in that test
  (and the same in any future leftover checks).

### F11. Settings: non-finite numeric duplicates override earlier valid values (audio fields included)

- Where: `crates/platform/src/settings.rs:229-234` (doc: "A value that
  fails to parse is ignored, so an earlier well-formed duplicate still
  applies"), numeric arms `:296-318` assign **any** successfully parsed
  f32 — and `NaN`, `inf`, `1e999` all parse successfully — then
  `sanitized()` (`:151-154,382-388`) maps them to the *default*, erasing
  the earlier valid value. This is the `daca298` duplicate/BOM change,
  adjacent to this round via the master-volume path.
- Evidence (probe): `master_volume=0.42` then `master_volume=NaN` → `0.8`
  (default); same for `=inf` and `=1e999`; `render_scale=0.5` then `=inf`
  → `1.0`. By contrast `=garbage` (parse failure) correctly keeps `0.42`,
  and `NaN` then `0.42` → `0.42`. So the documented "last *valid* wins"
  holds for parse failures but not for non-finite parses.
- Fix: in the f32 arms, only assign when the parsed value `is_finite()`
  (keep the previous value otherwise), matching the bool arms' behaviour.

### F12. Settings: BOM is only stripped at offset 0 of the whole file

- Where: `crates/platform/src/settings.rs:236` (`strip_prefix` on the
  full text), section detection at `:245`.
- Evidence (probe): `"; comment\n\u{feff}[audio]\nmuted=1\nmaster_volume=0.11"`
  → `muted=false, master_volume=0.8` — the `[audio]` section is silently
  dropped (the file-start BOM case shipped in `daca298` works). Our own
  writer emits no BOM, so this needs a hand-edited file with a leading
  comment — hence Low.
- Fix: also strip a leading `\u{feff}` from each line (after trimming)
  before the section check.

### F13. Stopwatch stopped-`lap()` is now a pure read — documented, but a double-count hazard for lap-summing callers

- Where: `crates/platform/src/time.rs:132-148` (semantics deliberately
  changed this round; running-lap accounting is verified fixed — see
  Passes).
- Evidence (probe): stopped with 3.13 ms banked, `lap()` returns 3.13 ms
  twice and `elapsed()` is unchanged; after `start()`+2 ms+`stop()`,
  `lap()` returns 5.67 ms (banked time included again). A caller that
  sums laps across a stop boundary counts the banked segment twice
  (`3.13 + 5.67 = 8.80` ms of "laps" for 5.67 ms of measured time). The
  old behaviour drained the bank; either contract is defensible, but the
  doc (`:134-136`) doesn't warn against summing stopped laps with later
  ones.
- Fix: one doc sentence: "a stopped `lap()` does not start a new lap;
  do not sum it together with laps taken after a later `start()`."

### F14. (Adjacent, pre-existing — not a `88a10d6` regression) `Vec3::normalize`/`length` remain scale-unsafe; `Quat::from_axis_angle` inherits it

- Where: `crates/math/src/vec.rs:88-103` (untouched by this round, unlike
  `clamp_length`), `crates/math/src/quat.rs:18-23` (`from_axis_angle`
  normalizes the axis with `Vec3::normalize`), `quat.rs:81-83`
  (`Quat::length` still squares in f32).
- Evidence (probe): `(1e30,0,0).normalize()` → `(0,0,0)`;
  `(1e-30,0,0).normalize()` → unchanged `(1e-30,0,0)` (length underflows
  to 0); `Quat::from_axis_angle((1e30,0,0), 1.0)` → `(0,0,0,0.877)`
  instead of `x=sin(0.5)≈0.479`; `(reference·1e20).length()` → `inf`
  while its `normalize().length()` → 1. Also note `clamp_length`'s
  correct huge results report `length() == inf` to any caller that
  verifies with `Vec3::length`.
- Fix: apply the same max-component scaling trick inside
  `Vec3::normalize`/`Vec2::normalize` (2 lines), and document or fix
  `length()` overflow (f64 `hypot` internally). Flagged here because
  round 2 fixed the identical pattern in `Quat::normalize` and
  `clamp_length` but left the Vec3 twins.

### F15. (Info) Crashed atomic writes orphan hidden temp files forever

- Where: `crates/platform/src/filesystem.rs:187-227,244-260`.
- Evidence: cleanup (`:223-225`) runs on handled errors only; a process
  crash between temp creation and rename leaves `.ferge-tmp-*` in the
  settings directory permanently (nothing sweeps them). Each interrupted
  save costs one small hidden file.
- Fix: optional — sweep stale `.ferge-tmp-*` entries older than the
  current process's lifetime on save (must not delete another live
  writer's temp; age-based or pid-liveness checks needed), or just
  document it next to the durability notes at `:174-186`.

---

## Verified clean (probe-confirmed, incl. the hunted regressions)

- **Saturated 1-worker `parallel_for` deadlock (round-1 F1): fixed.**
  Probe `saturated`: sole worker blocked on a gate, `parallel_for(64)`
  returns with all 64 hits done while the helper is still queued behind
  the blocker; shipped tests for worker-spawned-thread and
  submitted-job nesting also pass. Completion accounting
  (`thread.rs:147-196`) has no lost-wakeup: the lock-then-notify in
  `finish_item` plus recheck-under-lock in `wait` is correct.
- **Panicking job hanging its handle (round-1 F3): fixed** for the first
  waiter — shipped tests + probe confirm `submit` panics signal, workers
  survive `execute` panics, top-level `parallel_for` runs all items and
  re-raises (probe: 16/16 all-panic). Residual gaps are F2/F8/F9.
- **Pre-planted temp file clobbered (round-1 F10): fixed.** Probe:
  planted `victim.txt.<pid>.0.tmp` sentinel file and `…1.tmp` directory
  both intact after an atomic write; `create_new` + 17-try retry +
  `RandomState`-hashed fixed-length names (`filesystem.rs:196-212,
  244-260`) behave as documented. 255-char target names now work
  (probe: direct and atomic both OK at 200/240/250/255). Concurrent
  writers: 8 threads alternating 8 KiB/16 KiB payloads, 300 reader
  samples, **0 torn reads, 0 leaked temps** (by prefix scan, see F10).
  Read-only-target-on-Windows and rename-over-directory failures preserve
  the old file and clean up; bare-filename (parent `"."`) writes work;
  `""`/`"."`/`".."` error instead of panicking. Symlink planting could
  not be tested on this host (error 1314, privilege) — `create_new`
  (O_EXCL) closes that hole by construction. Parent-dir sync is now
  present on Unix and honestly documented as a no-op on Windows
  (`:262-273`) — round-1 F12 addressed as far as `std` allows.
- **Wrong-scale inverse accepted/rejected (round-1 F4/F5): fixed for
  uniform and row scaling.** Scalar multiples `1e±20·I`, `1e30·I`,
  `1e-13·I` all invert with residual ~1e-8; non-finite entries and
  non-finite results are rejected (`mat.rs:162-164,235-238`, shipped
  tests pass); duplicate rows/columns at scales `1e±20,1e±8` all `None`;
  perspective/ortho inverses round-trip to ~1e-8; near-singular
  δ-family verdicts are scale-invariant with excellent *componentwise*
  accuracy (eta ~1e-8 even where the absolute residual is 0.35 at
  cond≈1e7 — that residual is the f32 storage floor, not garbage).
  Residual hole is column scaling only (F3).
- **`Quat::to_euler` pole accuracy (round-1 F6) and extreme scales
  (F7): fixed.** Probe: 4000 random wide-range triples worst matrix
  error `5.9e-6`; pole-offset sweep (both poles, offsets 0…5e-2, incl.
  roll=π) worst `3.6e-7`; quats scaled by `1e±38, 1e±30, 1e20` all
  reconstruct to ~1e-7; zero/non-finite → `(0,0,0)` as documented;
  negated quat → identical euler. (One inherent limit, not a bug: a
  quat scaled to the minimum subnormal has its direction quantized away
  by f32 storage itself before `normalize` ever sees it.) Residual gaps
  are range/doc issues only (F5).
- **`Vec3::clamp_length` scale safety (round-1 F9): fixed.** Probe:
  `(3e38,3e38,3e38)` clamped to `MAX`/`inf`/`2e38` all correct
  componentwise; subnormal vector clamped to 0 → `ZERO`, to itself →
  unchanged; `max=-inf` → `ZERO`; `max=+inf` → unchanged copy. NaN `max`
  → 0 via `f32::max` semantics, now documented (`vec.rs:182-183`).
  (`length()` reporting `inf` for huge clamped results is F14.)
- **`Vec3::refract` degenerate guards (round-1 F8): mostly fixed.**
  Zero incident/normal, η ≤ 0/NaN/inf, NaN components → `ZERO` (shipped
  tests); NaN discriminant now counts as TIR (`vec.rs:159`). Residual
  gaps are F6/F7.
- **Stopwatch lap time loss (round-1 F14): fixed for running laps.**
  Probe: 100 000 tight laps sum to 6.3654 ms vs wall 6.3655 ms (~0.1 µs
  lost total). Stopped semantics changed deliberately (F13).
- **`ThreadPool` drop (round-1 F19): fixed from non-worker threads.**
  Shipped `dropping_the_pool_waits_for_queued_work` passes; drop drains
  queued helper no-ops after an early-returning `parallel_for` instead
  of hanging (helpers observe `next >= count` and exit). Residual hole
  is dropping *on* a worker (F1).
- **Settings adjacency:** file-start BOM works; parse-failing duplicate
  values keep the last valid value; `save()` to a bare filename and to
  nested paths round-trips through the atomic writer. Residual gaps are
  F11/F12. (Key-binding INI handling from `c8ceefa` was out of scope
  here — owned by the rebinding review.)
- **No UB found** in the changed code: `crates/math/src` contains no
  `unsafe`; `thread.rs`/`filesystem.rs`/`time.rs` changes are safe Rust
  (atomics wrap definedly, `Duration` overflow would need ~5.8e11 years
  of accumulated time). All defects above are hangs, panics, or wrong
  results — none is memory-unsafe.

## Suggested priority order

1. **F1** (self-join deadlock in `Drop`) — skip own-thread join + watchdog
   regression test.
2. **F2** (fast-path panic semantics) — reuse `run_item`/`Completion` inline.
3. **F3** (two-sided equilibration in `Mat4::inverse`) + tests; **F4** doc
   qualifier in the same edit.
4. **F5** (wrap yaw, fix pole doc), **F6** (refract debug asserts),
   **F11** (finite-only numeric assignment in `from_ini`).
5. **F7–F10, F12–F15**: one-line-to-small fixes and doc warnings
   (first-waiter semantics, self-wait warning, temp-leftover test filter,
   per-line BOM, stopped-lap warning, Vec3 normalize scaling, orphan-temp note).
