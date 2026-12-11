# QA — async streamer rework (`crates/asset/src/async_streamer.rs`)

Adversarial, read-only review of the merged Condvar/mpsc rework (commit
`a8668f7`). No source files were modified. Hunt areas: lost wakeups under
burst, spurious wakeups, shutdown draining / channel disconnect, completion
ordering, priority starvation, worker panics, `pending`/`in_flight`
accounting, and the meaningfulness of the 1000-request burst test.

## Verdict

The core queue discipline is sound for the *sequential* usage the in-repo
caller (`prologue/src/assets.rs:1158` `read_many`) actually uses: submissions
race workers safely, reads happen outside locks, shutdown drains then joins,
and the completion channel disconnects only after the workers exit. No lost
wakeup reproduced.

The weaknesses are at the API boundary, not the heap: the blocking waits hold
the completion mutex for their whole duration, `shutdown(&mut self)` can
never run concurrently with a parked `wait(&self)`, the `idle_workers` /
`wake_pending` accounting over-notifies and is fragile, `in_flight` is
decremented before the completion is sent, worker panics silently lose work,
and the queue/channel are unbounded with no aging. None of these are covered
by tests; several are not even reachable safely enough to test as written.

## Evidence — tests run

| Run | Command | Result |
|---|---|---|
| Full suite | `cargo test -p ow-asset async_streamer` | 9/9 passed, 1.06–1.31 s (×5 extra runs, all 9/9) |
| Burst only, ×20 | `cargo test -p ow-asset async_streamer::tests::burst_submission_of_1000_requests_completes_exactly_once_each -- --exact` | **20/20 passed**, 0.93–1.35 s each |

20/20 burst passes is real evidence against gross lost-wakeup/duplication
under *that* test's shape (see Finding 9 for why its shape is weak). It is not
evidence for the concurrent-`wait`/`poll`/`shutdown` paths in Findings 1–2,
which the suite never exercises concurrently.

## What held up under attack

- **No classic check-then-park lost wakeup.** The worker pops from the queue
  and parks on the Condvar under the same lock acquisition
  (`async_streamer.rs:161-178`); `submit` pushes and notifies under that lock
  (`:239-257`). A submission cannot land between an empty-queue check and the
  park without a notify being issued to a genuinely parked worker.
- **Spurious wakeups are functionally handled.** Every wake re-checks
  queue-then-shutdown (`:163-170`); a spurious return just re-parks. (Token
  accounting side-effects are Finding 3.)
- **Sequential shutdown is correct.** Flag set under lock (`:305-308`),
  pop is checked *before* shutdown so queued work drains (`:164-169`),
  `notify_all` after the guard drops (`:309`), workers joined without locks
  held (`:310-312`). Original `Sender` dropped at construction (`:232`) so
  the receiver disconnects exactly when the last worker exits; buffered
  completions drain before `wait()` returns `None`. Covered by
  `shutdown_drains_queued_reads_and_joins_workers` and
  `wait_drains_completions_after_shutdown_then_returns_none`.
- **Exactly-once pop** is under the mutex (`:164`); the heap ordering itself
  (`:117-128`, `total_cmp` + reversed sequence for FIFO ties) matches its
  unit test (`:474-492`).
- **Reads are outside every lock** (`:182`), so a slow read does not block
  submitters or `pending()`/`in_flight()` beyond brief bookkeeping.

## Findings

### Finding 1 — `wait`/`wait_timeout` hold the completion mutex for the whole block; `poll` and timeouts behind them break their contracts

- **Severity:** High (liveness/contract; not triggered by current sequential caller)
- **Location:** `crates/asset/src/async_streamer.rs:138, 262-288`
- **Evidence:** `wait` is `lock(&self.shared.completions).recv().ok()` (`:277`)
  and `wait_timeout` the same shape (`:285-287`). The `MutexGuard` temporary
  lives until the end of the full expression, i.e. the receiver lock is held
  while blocked in `recv`/`recv_timeout`. Consequences:
  1. `poll()` (`:263`), documented as a drain, blocks on that mutex for as
     long as a concurrent `wait()` is parked — indefinitely on an idle,
     never-shut-down streamer. The doc at `:274-275` admits "other drains
     … must wait" but not that this can be forever, nor that `poll` is
     therefore not a non-blocking call.
  2. `wait_timeout(timeout)` (`:284-288`) acquires the same mutex *before*
     starting `recv_timeout`, so its timeout does not start until the lock
     is won. A `wait_timeout(10ms)` issued behind a parked `wait()` can
     block arbitrarily long past 10 ms, then return `None` having never
     waited on the channel at all — violating the "gives up after
     `timeout`" contract (`:280-283`).
  3. Concurrent waiters serialize on the mutex rather than on the channel;
     the second waiter's timeout includes the first waiter's full wait.
  No test calls `poll`/`wait` concurrently (the only concurrent test,
  `parked_caller_is_woken_by_a_completion` at `:535-557`, has exactly one
  waiter and no poller).
- **Fix:** Don't park while holding the receiver lock. Replace
  `Mutex<Receiver>` + mpsc with a `Mutex<CompletedState>` + second
  `Condvar` (workers push + notify; `wait`/`wait_timeout` loop on the
  Condvar with a real deadline, spurious-safe; `poll` locks only to drain).
  Shutdown signals that Condvar too (see Finding 2). Short-term mitigation
  if the shape must stay: document the streamer as single-consumer and
  wait/poll mutually exclusive, and state that `wait_timeout` bounds only
  the channel wait, not lock acquisition.

### Finding 2 — `shutdown(&mut self)` can never wake a concurrently parked `wait(&self)`; the documented `None`-on-shutdown path is unreachable concurrently

- **Severity:** High (contract mismatch / liveness)
- **Location:** `crates/asset/src/async_streamer.rs:271-278, 300-320`
- **Evidence:** `wait` promises: "Returns `None` once the streamer has been
  shut down and every completed read has already been drained" (`:273-274`).
  But `wait(&self)` borrows the streamer for its whole (potentially
  unbounded) block, and `shutdown(&mut self)` / `Drop` both need `&mut`.
  In safe Rust those borrows cannot coexist: a thread parked in `wait()` on
  an idle streamer can only be released by a completion or by
  `wait_timeout` expiring — never by shutdown from another thread (in a
  scoped thread the spawner cannot take `&mut` until the waiter joins; via
  `Arc<AsyncStreamer>` there is no `&mut` at all). The `None` path is only
  reachable sequentially, after `shutdown()` has already returned and been
  called by the same thread that then calls `wait()` (exactly what the test
  at `:589-609` does — shutdown first, then wait).
- **Fix:** Make shutdown interior: store workers as
  `Mutex<Vec<JoinHandle<()>>>` (taken once), change `shutdown` to `&self`
  (idempotent via the taken vec + the existing flag), and
  `notify_all` both the work Condvar and — per Finding 1's redesign — the
  completion Condvar. `Drop` then calls the same `&self` shutdown. `submit`
  after shutdown already returns `false` under `&self`, so no other
  signature needs to change.

### Finding 3 — `idle_workers`/`wake_pending` wakeup accounting over-notifies and is fragile; the safety it buys is already provided by the lock discipline

- **Severity:** Medium (latent lost wakeup + wakeup storms; not reproduced in 20 burst runs)
- **Location:** `crates/asset/src/async_streamer.rs:146-151, 171-178, 247-258`
- **Evidence:**
  1. **Over-notification.** Each `submit` computes
     `to_wake = min(idle - wake_pending, queue.len())` using the *whole*
     queue length, not the newly added item. With 8 parked workers and no
     worker scheduled between submissions: submit#1 notifies 1 (queue=1),
     #2 notifies 2 more (queue=2, parked-notified=7), #3 notifies 3 more
     (queue=3) — 6 `notify_one` calls for 3 items, despite the comment at
     `:247-248` claiming "at most one parked worker per queued item". Up to
     `worker_count` workers wake for a handful of items; the rest re-park.
     All of this happens in a loop while holding the queue lock (`:254-256`).
  2. **Token drift is masked, not prevented.** Every `Condvar::wait` return
     unconditionally does `wake_pending.saturating_sub(1)` (`:177`),
     including spurious wakeups and `shutdown`'s `notify_all`. A spurious
     return silently consumes a token minted by a real `notify_one`, and
     the real return then saturates at 0. Functionally this happens to be
     rescued today because workers re-check the queue under the lock before
     parking — but the invariant `parked = idle - wake_pending` is then an
     approximation, and `saturating_sub` hides any drift instead of failing
     loudly in debug.
  3. **Correctness depends on unspecified `notify_one` distinctness.** The
     accounting assumes each `notify_one` issued against `idle` wakes a
     *distinct*, still-parked worker. `std` only promises waking "one of
     the threads currently waiting". If a notify is absorbed by a worker
     already waking (duplicate target), its token is never consumed: a
     woken worker will still drain the queue item-by-item before parking,
     but it re-parks with `wake_pending` still positive. Repeated incidents
     accumulate until `idle - wake_pending` saturates to 0 while workers
     are parked with work queued — `submit` then notifies nobody, forever.
     Constructed by trace; not observed on this platform in 25 suite runs,
     so likelihood here is low, but the hazard is designed-in and the
     simple design (below) doesn't have it.
- **Fix:** Delete `idle_workers` and `wake_pending`. `notify_one` once per
  `submit` (after the push; under or just after the lock is fine). This is
  the standard pattern and is correct here precisely because (a) push+notify
  and pop-check+park share one mutex, so no wakeup can be lost between
  check and park, and (b) a worker that finishes a read loops to pop before
  ever parking, so "lost" notifies aimed at busy workers are harmless.
  If the optimization must stay, use the delta:
  `to_wake = min(parked_unnotified, queue.len().saturating_sub(wake_pending))`
  and `debug_assert!` the invariant instead of saturating.

### Finding 4 — `in_flight` is decremented before the completion is sent; items transiently exist in no counter

- **Severity:** Low (no in-repo caller uses the counters for control flow)
- **Location:** `crates/asset/src/async_streamer.rs:184-194, 290-298`
- **Evidence:** The worker decrements `in_flight` under the queue lock
  (`:184-187`), drops the guard, and only then sends on the channel
  (`:190-194`). In between, the item is neither `pending()`, nor
  `in_flight()`, nor yet receivable by `poll()`: `submitted ≠ pending +
  in_flight + received` momentarily. Anyone using the counters as a
  completion/backpressure signal (the obvious use) can observe
  `pending()==0 && in_flight()==0` with a completion still undelivered.
  The beat also lets two workers' send order invert their finish order
  (decrement A, decrement B, send B, send A), definitional completion
  jitter on top of Finding 7. Post-shutdown assertions pass only because
  `shutdown` joins workers, i.e. after sends.
- **Fix:** Send first, then decrement — define `in_flight` as
  "popped but not yet handed off", which makes `pending + in_flight +
  handed-off = submitted` hold at every lock snapshot. If an exact
  submitted-accounting invariant is wanted, add a `completed_buffered`
  counter incremented under the same lock before the send.

### Finding 5 — Worker panic (or any lock-holder panic) silently loses the popped request and cascades through poisoned locks

- **Severity:** Medium (latent — `fs::read` doesn't panic today, but the cascade mechanics are all present)
- **Location:** `crates/asset/src/async_streamer.rs:155-157, 172-177, 182, 186, 243-245, 310-312`
- **Evidence:**
  1. `lock()` and the Condvar wait both `expect(..)` on poison (`:155-157`,
     `:175`). Any panic while holding the queue lock — e.g. the
     `next_sequence += 1` overflow in debug (`:244`), or an allocation
     failure abort-path in `BinaryHeap::push` (`:245`) — poisons every
     later lock in every worker and in `submit`/`poll`/`pending`: total,
     cascading failure from one fault.
  2. A worker that panics loses its already-popped request: no completion
     is ever sent, and `in_flight` (incremented at `:165`) is only
     decremented on the happy path with a plain `-= 1` (`:186`) — no RAII
     guard. The item vanishes from all counters simultaneously.
  3. `shutdown` swallows join errors (`let _ = worker.join();`, `:311`):
     a panicked pool shuts down "successfully". If the *last* worker
     panics, all `Sender`s drop and `wait()` returns `None` —
     indistinguishable from a clean drained shutdown — while `pending()`
     items are stranded forever. If only *some* workers panic, the pool
     silently shrinks. Downstream, `read_many`'s poll loop
     (`prologue/src/assets.rs:1183-1197`) has no disconnect/loss exit and
     would spin on `poll()` forever waiting for `outstanding` completions
     that will never arrive.
- **Fix:** Wrap the read in `catch_unwind` (or an RAII guard) so a worker
  fault becomes an `Err` completion and the decrement/send always run;
  recover poison with `into_inner()` (the state is plain counters/queues)
  or transition the streamer to a visible failed state instead of
  `expect`; log/assert on `join` error and consider respawning the worker.
  At minimum, document that a panicked worker loses its in-flight request.

### Finding 6 — Unbounded queue and unbounded completion channel: no backpressure anywhere

- **Severity:** Medium (resource exhaustion / shutdown latency)
- **Location:** `crates/asset/src/async_streamer.rs:212, 238-245, 188-194`
- **Evidence:** `submit` always pushes to an unbounded `BinaryHeap` and
  returns `true` unless shut down — there is no capacity and no
  reject/block option. Completions go over `mpsc::channel()` (unbounded,
  `:212`), so a consumer that stops polling while submissions continue
  accumulates every completed file's bytes in memory. Symmetrically,
  `shutdown` must drain the entire backlog before returning (`:300-312`),
  so a flooded queue makes shutdown/`Drop` arbitrarily slow. The comment
  at `:188-189` ("unbounded … send can only fail if the handle was
  dropped") treats unboundedness as a pure convenience.
- **Fix:** Offer a capacity (`new_with_capacity` / `sync_channel` with a
  bounded completion buffer and an explicit policy at the bound: reject in
  `submit`, block, or drop-oldest), and document the current unbounded
  semantics on `submit`/`new` if unbounded is kept deliberately.

### Finding 7 — Completion order is undocumented and is neither submission nor priority order with >1 worker; no sequence is exposed to disambiguate

- **Severity:** Low (Medium for duplicate-id callers)
- **Location:** `crates/asset/src/async_streamer.rs:86-95, 159-194` (consumer: `prologue/src/assets.rs:1156-1157, 1168-1192`)
- **Evidence:** Workers pop in priority/FIFO order but then race to send
  (`:190`); with ≥2 workers, completion order is finish order, which for
  differing file sizes is neither pop order nor submission order.
  `CompletedRead` carries only the caller-chosen `id` — no sequence — so
  duplicate ids are indistinguishable. `read_many` maps duplicate ids back
  to slots by FIFO-per-id assumption (`prologue/src/assets.rs:1170-1192`);
  two same-id requests with different paths/sizes/priorities can complete
  out of submission order and swap results. Current in-repo callers pass
  unique ids (`prologue/src/assets.rs:516-520, 988-990`), so this is latent,
  and `read_many`'s own output ordering (slot-indexed) is fine. The
  streamer docs never state an ordering guarantee either way.
- **Fix:** State explicitly that completions are unordered (finish order)
  in the module/`poll` docs, and/or add the request's `sequence` to
  `CompletedRead` so callers can match duplicates deterministically.
  `read_many` should either require unique ids or dispatch on an echoed
  sequence token.

### Finding 8 — Priority starvation is unbounded, and `NaN`/`+∞` priorities silently win (`total_cmp`)

- **Severity:** Low (starvation of `Low` is documented intent; the `NaN` case is not)
- **Location:** `crates/asset/src/async_streamer.rs:28-55, 63-72, 117-128`
- **Evidence:** The heap is a pure max-priority queue with no aging or
  deadlines: a continuous stream of `Critical`/`High` submissions starves
  `Low`/0.0 work until submissions stop — indefinitely for a long-lived
  streamer. `ReadPriority::Low` doc even blesses this ("safe to starve",
  `:35`), but `ReadRequest::priority` is a public arbitrary `f32`, so
  callers using small fractional weights (as `read_many` callers do) get
  the same unbounded starvation with no warning. Separately,
  `f32::total_cmp` (`:125`) orders positive `NaN` *above* `+∞`: a single
  `NaN`-priority request jumps ahead of `Critical` — deterministic, yes
  (the comment at `:120` says so), but surprising and untested. Negative
  and `−∞` priorities sink symmetrically.
- **Fix:** Sanitize on submit (clamp `NaN → 0.0`, cap `±∞`) or reject
  non-finite priorities; if fairness matters, add aging (effective
  priority grows with wait time/sequence age) or document "no aging;
  sustained higher-priority load starves lower priorities indefinitely"
  on `submit`.

### Finding 9 — The 1000-request burst test is a weak detector for the races it claims to cover

- **Severity:** Medium (test quality — the regressions in Findings 1–3 are undetectable by the current suite)
- **Location:** `crates/asset/src/async_streamer.rs:494-530` (also `:403-437`, `:541-545`)
- **Evidence:** Empirically it passed 20/20 runs above, and it *would*
  catch a gross lost wakeup (a stranded queue makes `wait_timeout` at
  `:512-514` fail after 30 s). But its shape avoids the dangerous paths:
  1. Files are created **inside** the submission loop (`:503-507`):
     an `fs::write` between every `submit` gives workers time to wake,
     pop, read a ~20-byte file, complete, and re-park. Queue depth stays
     tiny; the system is exercised mostly as "notify one idle worker per
     item", not as a burst against parked workers (the `wake_pending`
     path) nor against busy workers with a deep queue (the drain path).
  2. Single submitting thread, sequential `wait_timeout` receiver: no
     multi-submitter lock contention, no `poll`/`wait` concurrency
     (Findings 1–2), no completion-pressure on the channel.
  3. Priorities `(id % 4)` are submitted but never order-asserted — only
     the exact-once contents map is checked (`:520-522`), so priority
     regressions under burst are invisible.
  4. No depth assertion: nothing verifies the queue ever actually held
     more than ~`worker_count` items, i.e. that a "burst" happened.
  The priority test (`:410-437`) has the acknowledged gate race — its own
  comment (`:403-408`) concedes a fast disk/slow scheduler can let the
  32 MiB gate finish before the high-priority item is even submitted,
  flaking `completed[1]`. `parked_caller_is_woken_by_a_completion` sleeps
  a fixed 20 ms (`:545`); if the waiter thread isn't scheduled in time
  the completion is merely buffered and the test still passes without
  proving a wakeup occurred.
- **Fix:** Pre-create all files before submitting; occupy the workers
  deterministically first (gate read, released via a barrier/injected
  reader) so a deep queue forms; assert `pending()` is large (≫ workers)
  before releasing the gate; submit from several threads; mix file sizes
  including multi-MiB; assert exact-once *and* (for the single-worker
  gate variant) priority order. Add the missing concurrency tests: poll
  racing a parked `wait`, second `wait_timeout` behind a parked `wait`
  (timeout must still fire on time), `new(0)`, `NaN`/`∞` priorities,
  duplicate-id completion mapping, and multi-submitter bursts. A trait/
  closure injection point for the read would make the gate and
  worker-panic tests deterministic instead of size/timing-based.

### Finding 10 — Minor latent edges: spawn failure leaks detached workers; unbounded `worker_count`; sequence/`in_flight` unchecked arithmetic

- **Severity:** Low
- **Location:** `crates/asset/src/async_streamer.rs:145, 186, 219-228, 243-244`
- **Evidence:**
  - `new` `.expect`s on spawn (`:227`). If spawning worker *k* fails,
    already-spawned workers sit in the local `Vec`; the panic unwinds,
    handles drop and **detach** the threads, which hold `Arc<Shared>`
    (hence the `Receiver`) and park forever — no shutdown flag is ever
    set. `worker_count` also has no upper clamp: `new(usize::MAX)` panics
    in `Vec::with_capacity` (`:220`) before any thread exists.
  - `next_sequence: u64` wraps after 2^64 submits — practically
    unreachable, but in debug it panics while holding the queue lock
    (poisoning per Finding 5); in release it wraps silently and FIFO
    tie-breaking inverts for new items.
  - `in_flight -= 1` (`:186`) relies on the increment at `:165` having
    happened; any future accounting change turns a bug into a debug
    panic-under-lock / release wrap to `usize::MAX`.
  - `shutdown` is an unbounded drain (`:300-313`): a worker blocked in
    `fs::read` on a FIFO/device/stalled network FS makes `shutdown` and
    `Drop` hang indefinitely; there is no cancel/abandon variant. This is
    the documented graceful semantics, but `Drop` hanging during unwind
    is worth a doc warning.
- **Fix:** Clamp `worker_count` (e.g. to a sane max or
  `available_parallelism`-derived bound); on spawn error, set `shutdown`,
  `notify_all`, and join the already-spawned workers before panicking or
  returning an error (consider returning `io::Result<Self>`); use
  `checked_add`/`wrapping_add` for the sequence with an explicit policy;
  document the blocking-drain nature of `Drop`.

## Coverage gaps (no test exists)

Concurrent `poll` vs `wait`; concurrent `wait_timeout` timeout accuracy;
shutdown racing a parked `wait` (currently impossible — Finding 2);
multi-threaded submitters; `AsyncStreamer::new(0)` (clamped at `:219`);
`NaN`/`±∞`/negative priorities; duplicate-id submissions; the
`pending`/`in_flight` invariant under a gated read; worker-panic loss;
stuck-read shutdown. Each maps to a finding above.

## Bottom line

Ship-shape for today's sequential `poll`-loop caller, and the burst test
(20/20) gives reasonable confidence there is no everyday lost wakeup. The
risks worth fixing before anyone builds a concurrent consumer on
`wait`/`wait_timeout` are Findings 1–2 (completion-mutex parking +
`&mut` shutdown), then 3 (wakeup accounting), 5 (panic loss), and 6
(unbounded buffers). Findings 4 and 7–10 are documentation-sized fixes
plus the deterministic-gate test rework in Finding 9.
