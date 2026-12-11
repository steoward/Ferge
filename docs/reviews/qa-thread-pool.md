# Adversarial QA — thread pool & `Mat4::inverse` (commit `12e291d` fixes)

Scope: `crates/platform/src/thread.rs`, `crates/math/src/mat.rs` (inverse) as of
`12e291d fix(math,platform): pool self-join, panic-safe parallel_for, two-sided
matrix inversion …`. Read-only review; no source files modified. Probes were
built in `%TEMP%\opencode\qa-thread-pool-probe` (path-deps on `ow-math`/
`ow-platform`), every probe run as its own process under a 6 s watchdog.

Shipped tests: `cargo test -p ow-math -p ow-platform` → **126 passed**
(50 math + 76 platform), 0 failed. `thread::` (21) and `mat::` (11) re-run
5× — stable. No regression of the shipped suite found; the findings below are
residuals the shipped tests do not cover.

---

## TP-1 — HIGH — `ThreadPool::drop` on a worker still deadlocks (joined peer workers)

- **Where:** `crates/platform/src/thread.rs:378-396`, esp. `:384-394`
  (only the calling worker's handle is detached; all other workers are joined).
- **Evidence:** probe `drop_peer_deadlock` (3/3 runs, watchdog timeout):
  2-worker pool; job B signals "started" then waits on a gate; job A (other
  worker) drops the last `Arc<ThreadPool>` — `Drop` detaches A but joins B;
  A would open B's gate only *after* `drop` returns → circular wait, both
  workers stuck forever (deadlock + permanently leaked threads). Companion
  probe `drop_from_worker_joins_other`: after post-drop code in job A, the
  peer's flag is already set (`7`) — i.e. drop-on-worker blocks until peer
  *jobs that may depend on the dropping job* finish. The single-worker case
  fixed by `12e291d` works (`drop_self_queued_runs` PASS; queued work still
  drains on the detached worker, and `thread_leak_check` shows the process
  thread count returns to baseline: base=3, after normal drop=3, after
  self-drop+drain=3).
- **Fix:** when `current` is one of the pool's workers, detach **all**
  workers (drop every `JoinHandle`), not just self. The queue is already
  closed (`sender.take()`), so detached workers drain remaining jobs and
  exit on `Err` from `recv` — no leak (verified by `thread_leak_check`
  mechanics). Trade-off to document: drop-from-a-worker no longer guarantees
  peer jobs have finished when `drop` returns; that guarantee is
  unimplementable without risking exactly this deadlock.

## TP-2 — MEDIUM — `JobHandle::wait` has no work-helping; worker-spawned threads deadlock on same-pool `submit`+`wait`

- **Where:** `crates/platform/src/thread.rs:111-120` (`JobDone::wait` is a
  pure condvar sleep), `:138-144` (doc warning covers only "call this from a
  pool worker").
- **Evidence:** probe `spawned_submit_wait_same_pool` — **TIMEOUT (>6 s)**:
  1-worker pool; the job spawns a thread and joins it; the spawned thread
  (not a pool worker, so the documented warning does not literally apply,
  and thread-locals do not propagate — the exact F2 pattern `parallel_for`
  was fixed for) submits to the same pool and waits; the only worker is
  blocked joining it. Probe `cross_pool_cycle` — **TIMEOUT**: A's worker
  waits on a B job that waits on an A job → same shape across pools.
  Direct worker `submit`+`wait` (`submit_wait_same_pool_worker`) also times
  out but is documented at `:138-141`; the spawned-thread and cross-pool
  variants are not.
- **Fix:** make `wait` help execute queued work while waiting (as
  `parallel_for`'s caller participation already does): equip `JobDone` with
  the pool's receiver (`Arc<Mutex<Receiver>>` already exists at `:227`) and
  in the wait loop `try_lock` + `try_recv` + run one job (under
  `WorkerScope` + `catch_unwind`) before sleeping on the condvar with a
  timeout. When all workers are busy the receiver lock is free and the
  waiter runs the very job it needs; when a worker is idle in `recv` it
  holds the lock and takes the job itself. Short of that, expand the doc
  warning to threads spawned/joined by workers and to cross-pool wait
  cycles.

## TP-3 — MEDIUM (documented design) — panic payload delivered to first waiter only; other clones swallow it silently

- **Where:** `crates/platform/src/thread.rs:111-120` (payload `take()`n at
  `:116`), documented `:138-139`.
- **Evidence:** probe `first_waiter_sequential`: 1st `wait()` panics,
  2nd and 3rd return normally (`is_done=true`). Probe
  `first_waiter_concurrent`: job panics, 8 concurrent waiters → **panics=1,
  normals=7**. Also `handle_panic_after_pool_drop`: panic retained after
  pool drop, again first-waiter-only. Any second owner waiting later (error
  reporter, shutdown join) observes success for a failed job.
- **Fix:** retain a cloneable copy of the failure: at `complete()` time
  (`:102-109`) also extract a message (`&str`/`String` downcast, else a
  generic "job panicked"); subsequent waiters re-panic with
  `resume_unwind(Box::new(message))` while the first keeps the original
  payload. Or make `wait` consuming/`Result`-returning and remove `Clone`
  semantics. At minimum this should be called out in the type-level doc on
  `JobHandle` (`:127-133`), not only on `wait`.

## TP-4 — LOW — `parallel_for`'s delivered panic is timing-dependent, not the lowest-index (nor deterministically "first") panic

- **Where:** `crates/platform/src/thread.rs:182-187` (`record_panic` keeps
  whichever payload locks first), `:19` and `:315-316` ("the first panic").
- **Evidence:** probe `panic_payload_temporal`: item 0 sleeps 80 ms then
  panics `item0-late`; items 1..19 panic immediately. Delivered payload was
  `item2-early` — never item 0's, and which early index wins is a scheduling
  race. All items still ran exactly once and exactly one panic was raised
  (contract otherwise kept).
- **Fix:** either document "a panic — the first *recorded*, which is
  timing-dependent when several items panic", or record `(index, payload)`
  and keep the lowest index for deterministic delivery (cost: one slot per
  count, or keep min-index under the existing mutex without storing all).

## MATH-1 — HIGH (general-matrix contract) — `Mat4::inverse` can return `Some(garbage)` for dense, hugely-scaled matrices

- **Where:** `crates/math/src/mat.rs:162-262`; equilibration `:181-204`
  (2 Sinkhorn passes), Gauss–Jordan `:215-248`, unscale + finiteness check
  `:250-261`. No residual verification of the candidate inverse.
- **Evidence:** probe `math_loguniform_strict` (20 000 dense matrices,
  entries mantissa 0.1–10 × 10^U(−30,30), deterministic ×3 runs):
  18 118 returned `Some`, of which **1 123 (6.2 %) have componentwise
  backward error > 1e-4 and 718 > 1e-2** (`|AB−I|/(|A||B|+1)`, worst = 1.0,
  i.e. some `AB` entries are entirely wrong). Worst case (column-major
  `m=[2.3107686e-23, 1.5779084e20, -5.109033e18, 7.064359e19, 4.3098995e-16,
  4.4681284e-25, -4.761343e-20, -3.8386046e-25, -9.312534e28, 2.1683756e-18,
  -1.1674307e29, -2.3467044e19, 3.7430233e-15, 2.281377e16, -3.7294985e-21,
  148922930.0]`): exact rational inverse is fully f32-representable
  (entries 4.0e-39…2.3e15) and rounding it to f32 gives backward error
  3.1e-8, yet the function returns `Some` with backward error 1.0.
  Mechanism (verified by replicating the algorithm in Python on sample 75,
  backward 0.9999): after equilibration the pivots are all ≈1.0, but small
  entries of `Aeq⁻¹` (true ≈3e-30 for one entry) are produced by cancelling
  O(1) terms and come out as 0 / ~1e-16 noise; unscaling divides by
  `row_scale=1.4e-9`, amplifying the loss into a completely wrong (but
  finite, representable) f32 inverse entry, and `AB` entries that are
  differences of two ~1e4 terms lose all accuracy. The algorithm is
  normwise-stable on the equilibrated matrix but not componentwise-accurate
  after two-sided unscaling.
- **Scope note (practical impact):** transform-shaped matrices are
  unaffected — see passes below (T·S grid to 1e±35 incl. rotations,
  `Dr·B·Dc` with independent per-row/per-col scales to 1e±18 on diag-dominant
  bases, 4000 random T·R·S matrices under `Dr·(T·R·S)·Dc` to 1e±12: zero
  failures). The failure needs dense general matrices whose equilibrated
  form is componentwise ill-conditioned.
- **Fix:** verify the candidate before returning: compute the componentwise
  backward error in f64 against the original matrix; if above tolerance
  (e.g. 1e-3), attempt one iterative-refinement step in f64
  (`B += B·(I − A·B)` with the *original* `A`) and re-verify, else return
  `None` (a rejection is far better than a silently wrong `Some`, and
  matches the documented near-singular contract). Product terms are bounded
  by f32max² ≈ 1e77, safely inside f64.

## MATH-2 — LOW — same root cause: normwise pivot test rejects some inverses that are componentwise accurate and representable

- **Where:** `crates/math/src/mat.rs:213` (`PIVOT_EPSILON = 1e-12` on the
  equilibrated matrix), `:222-224`.
- **Evidence:** in the 20 000-matrix log-uniform sweep, 187 matrices were
  rejected although an f64 reference inverse with residual < 1e-6 and all
  entries f32-representable exists; exact-rational check of two (samples
  119/120) shows equilibrated pivots 4.4e-20 / 2.3e-15 (→ `None`) while the
  exact inverse rounded to f32 has backward error ≈3–4e-8. These matrices
  are normwise ill-conditioned *after* equilibration, so rejection is
  defensible under the current "near-singular" definition — but it means the
  verdict is not purely a function of representability/componentwise
  conditioning as the doc (`:155-159`) implies.
- **Fix:** same residual verification as MATH-1, used as an *acceptance*
  path: if the pivot test fails but a candidate computed via refinement
  verifies componentwise, return it; document whichever definition of
  near-singular is intended.

---

## Verified — no defect found

Thread pool (each probe = separate process, 6 s watchdog):

| Probe | Result |
|---|---|
| `parallel_all_panic_paths` | PASS — top-level, nested-inline, worker fast-path, and worker-spawned-thread paths: all 20 items run (multiple panics/item), exactly one panic re-raised, pool reusable afterwards on every path |
| `completion_stress` | PASS — 900 `parallel_for` (w=1/2/4, counts 1–13, ~180 panicking): exactly-once, no lost wakeup in `Completion` (`thread.rs:172-197` lock-before-notify + recheck-under-lock is sound) |
| `multi_caller_stress` | PASS — 8 concurrent callers × 50 calls on one pool |
| `saturated_helpers_no_rerun` | PASS — caller completes all 64 items while the only worker is blocked; after unblock+drop, 64 runs / 64 unique (no helper re-runs, no double-completion) |
| `scope_reuse_after_panic` | PASS — after a panicking `parallel_for`, next call's items run on 3 distinct threads (`IN_PARALLEL_FOR`/`WorkerScope` restored, no TLS leak) |
| `cross_pool_parallel_nested`, `cross_pool_saturated_inline`, `cross_pool_worker_wait`, `parallel_from_item_spawned` | PASS — cross-pool/nested/spawned `parallel_for` and cross-pool handle waits complete (worker-flag inline path + caller participation) |
| `drop_self_queued_runs`, `thread_leak_check` | PASS — single-worker self-drop drains queued work; OS thread count returns to baseline after both normal and self drop (no leak in the non-deadlocking paths) |
| `zero_one` | PASS — `new(0)` clamps to 1, `new(1)`, count 0/1, reuse after panic |
| shipped tests | PASS — 126/126, thread/mat subsets stable 5× |

Math inverse:

| Probe | Result |
|---|---|
| `math_grid` (T·S asymmetric 1e±35, T·R·S) | PASS — 344 cases, backward ≤ ~1e-7 scale, no false rejects with representable inverse |
| `math_rowcol_range` | PASS — `Dr·B·Dc`, B diag-dominant, independent row/col scales to 1e±8/±12/±15/±18: 4000/4000 each, zero `None`-but-representable, zero bad-`Some` |
| `math_transform_scaled` | PASS — 4000 random T·R·S under per-row/col 1e±12 scaling |
| `math_extreme_diag`, `math_perspective` (incl. ortho extremes) | PASS |
| `math_singular_pow2` | PASS — 5000 *exactly* singular f32 matrices (integer base × 2^k row/col scales, k∈[−60,60], verified exact in f32): all rejected. (An earlier probe with non-power-of-two scales showed "false accepts" — investigated and dismissed: f32 rounding of the entries destroys the exact singularity, so those matrices genuinely are invertible.) |
| `math_nan_inf_subnormal` | PASS — NaN/±inf at every one of 16 positions rejected; diag(f32 min subnormal) → `None` (inverse overflows); diag(1e-38) → `Some(1e38)`; −0.0 / zero-row rejected |
| bounded scaled near-singular (δ=1e-2…1e-12, per-row/col 1e±17, exact-rational check) | PASS — correct verdicts whenever the exact inverse is f32-representable (earlier all-`None` readings with 1e±25 scales were dismissed: those inputs contain ±inf entries) |

## Method notes

- Probes: `%TEMP%\opencode\qa-thread-pool-probe\src\main.rs` (one process
  per probe, 6 s watchdog thread + `process::exit`, so a deadlock cannot
  hang the harness); exact-rational (Python `Fraction`) reference inverses
  used to classify `math_loguniform` failures — the f64 reference in the
  Rust probe is itself unreliable on those matrices, so MATH-1 rests on the
  objective backward-error measurement plus exact verification of the
  worst cases, not on the f64 reference.
- Deadlock probes that timed out (`submit_wait_same_pool_worker`,
  `spawned_submit_wait_same_pool`, `cross_pool_cycle`) and TP-1's peer
  deadlock are deterministic (re-run 3× for TP-1).
- No source files were modified; the only workspace write is this report.
