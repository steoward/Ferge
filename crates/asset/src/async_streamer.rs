//! Prioritized asynchronous read queue for streaming assets off disk.
//!
//! [`AsyncStreamer`] owns a pool of named worker threads that pull requests
//! from a shared priority queue (highest priority first, FIFO within the same
//! priority) and read whole files with [`std::fs::read`]. Completed reads are
//! buffered until the caller drains them with [`AsyncStreamer::poll`], blocks
//! for them with [`AsyncStreamer::wait`], or waits with a timeout via
//! [`AsyncStreamer::wait_timeout`].
//!
//! All shared state (queue, counters, completed reads) lives behind one
//! [`std::sync::Mutex`] and two [`std::sync::Condvar`]s: one wakes parked
//! workers, the other wakes parked consumers. Blocking consumers park on the
//! completion condvar and release the mutex while parked, so a parked `wait`
//! never blocks `poll`, another `wait_timeout`, or a submission.
//!
//! # Completion order
//!
//! Completions are delivered in *finish order*, not submission or priority
//! order: with more than one worker, two requests can be popped in priority
//! order and still complete in either order. [`CompletedRead::sequence`] is the
//! request's submission sequence, so callers that reuse ids can map a
//! completion back to the exact request that produced it.
//!
//! # Shutdown
//!
//! [`AsyncStreamer::shutdown`] is graceful and takes `&self`: it stops new
//! submissions, lets workers finish everything already queued, joins them, and
//! only then closes the completion stream. It can therefore be called from
//! another thread while a consumer is parked in [`AsyncStreamer::wait`], which
//! then drains the remaining completions and returns `None`. [`Drop`] calls it,
//! so dropping the streamer never leaves detached readers behind. Because it
//! waits for queued reads, `Drop` (and `shutdown`) can block for as long as a
//! worker is stuck in the underlying read (a stalled network file system, a
//! FIFO, a stuck device); there is deliberately no cancel/abandon variant.
//!
//! # Buffering
//!
//! [`AsyncStreamer::new`] keeps the pending queue unbounded, while
//! [`AsyncStreamer::new_with_capacity`] bounds it and rejects submissions once
//! it is full. Completed reads are always buffered without a bound: a consumer
//! that stops draining while submissions continue will accumulate completed
//! file contents in memory. Draining completions is the consumer's job.

use std::any::Any;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Largest worker pool the streamer will spawn.
///
/// Keeps `AsyncStreamer::new` from trying to reserve or spawn an absurd number
/// of threads; anything above this is clamped down.
const MAX_WORKERS: usize = 256;

/// Coarse priority levels for read requests.
///
/// `ReadRequest::priority` stays a plain `f32` so callers can use arbitrary
/// weights; this enum is a convenient ordered set of standard levels that
/// converts into that scale via [`ReadPriority::as_f32`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReadPriority {
    /// Background prefetch, safe to starve.
    Low,
    /// Default priority for ordinary asset loads.
    Normal,
    /// Needed soon, for example a sector entering the view cone.
    High,
    /// Needed now, for example the asset under the player.
    Critical,
}

impl ReadPriority {
    /// Numeric weight understood by [`AsyncStreamer::submit`].
    pub const fn as_f32(self) -> f32 {
        match self {
            Self::Low => 0.0,
            Self::Normal => 0.5,
            Self::High => 1.0,
            Self::Critical => 2.0,
        }
    }
}

impl From<ReadPriority> for f32 {
    fn from(priority: ReadPriority) -> Self {
        priority.as_f32()
    }
}

/// A single file read waiting to be processed.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadRequest {
    /// Caller-chosen identifier echoed back in [`CompletedRead`].
    pub id: u64,
    /// File to read.
    pub path: PathBuf,
    /// Higher values are read first; ties are served in submission order.
    ///
    /// Non-finite values are sanitized by [`AsyncStreamer::submit`]: `NaN`
    /// becomes `0.0`, `+∞` becomes `f32::MAX`, and `-∞` becomes `f32::MIN`.
    pub priority: f32,
}

impl ReadRequest {
    /// Builds a request from an id, a path, and anything convertible to the
    /// numeric priority scale (an `f32` or a [`ReadPriority`]).
    pub fn new(id: u64, path: impl Into<PathBuf>, priority: impl Into<f32>) -> Self {
        Self {
            id,
            path: path.into(),
            priority: priority.into(),
        }
    }
}

/// Result of one finished read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedRead {
    /// Submission sequence of the originating request.
    ///
    /// Sequences start at zero for a fresh streamer and increase by one per
    /// accepted submission. They disambiguate completions whose [`id`] is not
    /// unique; completion order itself is unspecified (finish order).
    ///
    /// [`id`]: CompletedRead::id
    pub sequence: u64,
    /// Identifier of the originating [`ReadRequest`].
    pub id: u64,
    /// File that was read.
    pub path: PathBuf,
    /// File contents, or a description of the I/O error.
    pub result: Result<Vec<u8>, String>,
}

/// Why [`AsyncStreamer::try_submit`] rejected a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitError {
    /// The streamer has been shut down and accepts no new work.
    Shutdown,
    /// A bounded pending queue is full; retry after completions are drained
    /// or in-flight reads finish.
    Full,
}

impl fmt::Display for SubmitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shutdown => formatter.write_str("async asset streamer is shut down"),
            Self::Full => formatter.write_str("async asset streamer queue is full"),
        }
    }
}

impl std::error::Error for SubmitError {}

/// A request plus its submission sequence, used to break priority ties FIFO.
struct QueuedRequest {
    request: ReadRequest,
    sequence: u64,
}

impl PartialEq for QueuedRequest {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for QueuedRequest {}

impl PartialOrd for QueuedRequest {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuedRequest {
    fn cmp(&self, other: &Self) -> Ordering {
        // `BinaryHeap` is a max-heap, so the highest priority pops first.
        // `total_cmp` keeps the ordering deterministic even for NaN weights
        // (which `submit` sanitizes away anyway).
        // For equal priorities, the earlier submission is greater, so it pops
        // first (FIFO).
        self.request
            .priority
            .total_cmp(&other.request.priority)
            .then_with(|| other.sequence.cmp(&self.sequence))
    }
}

/// State shared between the streamer handle and its workers.
struct Shared {
    /// Queue, counters and buffered completions, guarded by one mutex so every
    /// snapshot is consistent (in particular a completion is buffered and
    /// `in_flight` decremented in one critical section).
    state: Mutex<State>,
    /// Wakes parked workers when work arrives or the streamer shuts down.
    work_available: Condvar,
    /// Wakes parked consumers when a read completes or the stream closes.
    completions_available: Condvar,
    /// Test-only injection point for the read itself, so gated reads and
    /// worker panics can be exercised deterministically.
    #[cfg(test)]
    read_hook: Mutex<Option<TestReader>>,
}

#[cfg(test)]
type TestReader = Arc<dyn Fn(&Path) -> std::io::Result<Vec<u8>> + Send + Sync>;

#[derive(Default)]
struct State {
    queue: BinaryHeap<QueuedRequest>,
    in_flight: usize,
    next_sequence: u64,
    shutdown: bool,
    completions: VecDeque<CompletedRead>,
    /// Set once every worker has exited; `wait` then returns `None` after the
    /// buffered completions are drained.
    completions_closed: bool,
    /// Optional bound on queued (not yet popped) requests.
    max_pending: Option<usize>,
}

/// Clamps a requested pool size into `1..=MAX_WORKERS`.
fn clamped_worker_count(requested: usize) -> usize {
    requested.clamp(1, MAX_WORKERS)
}

/// Maps arbitrary weights onto a total order: `NaN` is treated as the default
/// `0.0` and infinities are capped at the finite extremes.
fn sanitize_priority(priority: f32) -> f32 {
    if priority.is_nan() {
        0.0
    } else {
        priority.clamp(f32::MIN, f32::MAX)
    }
}

/// Locks a mutex, recovering from poisoning.
///
/// The guarded state is plain counters, queues and buffered values, and every
/// update is either infallible or leaves the state consistent, so a panicked
/// holder does not justify turning one fault into a cascading failure across
/// every worker and caller.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Waits on a condvar, recovering from poisoning like [`lock`].
fn wait_on<'a, T>(condvar: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    condvar
        .wait(guard)
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// [`Condvar::wait_timeout`] with poison recovery; returns `true` on timeout.
fn wait_timeout_on<'a, T>(
    condvar: &Condvar,
    guard: MutexGuard<'a, T>,
    timeout: Duration,
) -> (MutexGuard<'a, T>, bool) {
    match condvar.wait_timeout(guard, timeout) {
        Ok((guard, result)) => (guard, result.timed_out()),
        Err(poisoned) => {
            let (guard, result) = poisoned.into_inner();
            (guard, result.timed_out())
        }
    }
}

/// Best-effort text for a panic payload.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Performs the actual read, honoring the test-only injection hook.
fn read_request(shared: &Shared, path: &Path) -> std::io::Result<Vec<u8>> {
    #[cfg(test)]
    {
        let hook = lock(&shared.read_hook).clone();
        if let Some(hook) = hook {
            return hook(path);
        }
    }
    #[cfg(not(test))]
    let _ = shared;
    std::fs::read(path)
}

/// Decrements `in_flight` on drop, so a fault after a pop cannot leak the
/// counter. It is dropped *after* the completion is buffered.
struct InFlightGuard<'a> {
    shared: &'a Shared,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.shared.state);
        // Saturating: the guard is the only decrement path, so underflow would
        // be a bug, but it must never wrap or panic while unwinding.
        state.in_flight = state.in_flight.saturating_sub(1);
    }
}

fn worker_loop(shared: Arc<Shared>) {
    loop {
        let queued = {
            let mut state = lock(&shared.state);
            loop {
                if let Some(queued) = state.queue.pop() {
                    state.in_flight = state.in_flight.saturating_add(1);
                    break queued;
                }
                if state.shutdown {
                    return;
                }
                // No idle/wake token bookkeeping is needed: push+notify and
                // pop-check+park share this mutex, so a submission cannot slip
                // between the empty check and the wait.
                state = wait_on(&shared.work_available, state);
            }
        };

        let in_flight = InFlightGuard { shared: &shared };
        let QueuedRequest { request, sequence } = queued;

        // The read happens outside every lock. A panic becomes an `Err`
        // completion instead of silently losing the already-popped request.
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            read_request(&shared, &request.path).map_err(|error| error.to_string())
        })) {
            Ok(result) => result,
            Err(payload) => Err(format!(
                "asset read worker panicked while reading {}: {}",
                request.path.display(),
                panic_message(payload.as_ref())
            )),
        };

        // Buffer the completion before dropping the guard: anyone who observes
        // `in_flight() == 0` can already receive this read.
        {
            let mut state = lock(&shared.state);
            state.completions.push_back(CompletedRead {
                sequence,
                id: request.id,
                path: request.path,
                result,
            });
            shared.completions_available.notify_one();
        }
        drop(in_flight);
    }
}

/// Multi-threaded, priority-ordered file read queue.
///
/// Requests are read by `worker_count` named worker threads. Results can be
/// drained with [`poll`](Self::poll) or awaited with [`wait`](Self::wait) /
/// [`wait_timeout`](Self::wait_timeout); [`shutdown`](Self::shutdown) drains the
/// queue, joins the workers, and is also invoked by [`Drop`].
pub struct AsyncStreamer {
    shared: Arc<Shared>,
    /// Taken exactly once by [`AsyncStreamer::shutdown`]; the mutex serializes
    /// concurrent shutdowns so late callers wait for the joins to finish.
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl AsyncStreamer {
    /// Spawns `worker_count` named worker threads (at least one, at most
    /// [`MAX_WORKERS`]) with an unbounded pending queue.
    pub fn new(worker_count: usize) -> Self {
        Self::build(worker_count, None)
    }

    /// Like [`new`](Self::new), but rejects submissions once `max_pending`
    /// requests are queued and not yet picked up by a worker.
    ///
    /// This is producer-side backpressure: [`submit`](Self::submit) returns
    /// `false` and [`try_submit`](Self::try_submit) returns
    /// [`SubmitError::Full`] while the queue is full. `max_pending` is clamped
    /// to at least one. Completed reads are still buffered without a bound (see
    /// the module docs).
    pub fn new_with_capacity(worker_count: usize, max_pending: usize) -> Self {
        Self::build(worker_count, Some(max_pending.max(1)))
    }

    fn build(worker_count: usize, max_pending: Option<usize>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                max_pending,
                ..State::default()
            }),
            work_available: Condvar::new(),
            completions_available: Condvar::new(),
            #[cfg(test)]
            read_hook: Mutex::new(None),
        });

        let worker_count = clamped_worker_count(worker_count);
        let mut workers = Vec::with_capacity(worker_count);
        for index in 0..worker_count {
            let worker_shared = Arc::clone(&shared);
            match thread::Builder::new()
                .name(format!("ow-asset-streamer-{index}"))
                .spawn(move || worker_loop(worker_shared))
            {
                Ok(worker) => workers.push(worker),
                Err(error) => {
                    // Stop the workers that did spawn before unwinding; a bare
                    // panic here would detach them and they would park forever
                    // holding the pool.
                    {
                        let mut state = lock(&shared.state);
                        state.shutdown = true;
                    }
                    shared.work_available.notify_all();
                    for worker in workers.drain(..) {
                        let _ = worker.join();
                    }
                    panic!("failed to spawn async asset streamer worker {index}: {error}");
                }
            }
        }

        Self {
            shared,
            workers: Mutex::new(workers),
        }
    }

    /// Queues a request.
    ///
    /// Returns `false` when the streamer has been shut down or a bounded queue
    /// (see [`new_with_capacity`](Self::new_with_capacity)) is full. Use
    /// [`try_submit`](Self::try_submit) to distinguish the two.
    pub fn submit(&self, request: ReadRequest) -> bool {
        self.try_submit(request).is_ok()
    }

    /// Queues a request, reporting why it was rejected.
    ///
    /// Non-finite priorities are sanitized before queueing (see
    /// [`ReadRequest::priority`]). There is no aging: sustained higher-priority
    /// load can starve lower priorities indefinitely.
    pub fn try_submit(&self, request: ReadRequest) -> Result<(), SubmitError> {
        let mut state = lock(&self.shared.state);
        if state.shutdown {
            return Err(SubmitError::Shutdown);
        }
        if state
            .max_pending
            .is_some_and(|max_pending| state.queue.len() >= max_pending)
        {
            return Err(SubmitError::Full);
        }
        let sequence = state.next_sequence;
        // Wrapping is the documented overflow policy: after 2^64 submissions
        // FIFO tie-breaking restarts, but the lock is never poisoned by an
        // arithmetic panic.
        state.next_sequence = state.next_sequence.wrapping_add(1);
        state.queue.push(QueuedRequest {
            request: ReadRequest {
                priority: sanitize_priority(request.priority),
                ..request
            },
            sequence,
        });
        self.shared.work_available.notify_one();
        Ok(())
    }

    /// Drains every read that has completed since the last call.
    ///
    /// This never blocks on a parked [`wait`](Self::wait). Completions are in
    /// finish order, which is neither submission nor priority order; use
    /// [`CompletedRead::sequence`] to match them to requests.
    pub fn poll(&self) -> Vec<CompletedRead> {
        lock(&self.shared.state).completions.drain(..).collect()
    }

    /// Blocks until one read completes and returns it.
    ///
    /// Returns `None` once the streamer has been shut down and every completed
    /// read has already been drained. The state lock is released while this
    /// call is parked, so concurrent drains and submissions are not blocked.
    pub fn wait(&self) -> Option<CompletedRead> {
        let mut state = lock(&self.shared.state);
        loop {
            if let Some(read) = state.completions.pop_front() {
                return Some(read);
            }
            if state.completions_closed {
                return None;
            }
            state = wait_on(&self.shared.completions_available, state);
        }
    }

    /// Like [`wait`](Self::wait), but gives up after `timeout`.
    ///
    /// The deadline is measured from the call, including any time spent
    /// acquiring the lock, so another parked waiter cannot extend it.
    /// `None` means the timeout elapsed, or the streamer was shut down and
    /// every completion has already been drained.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<CompletedRead> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = lock(&self.shared.state);
        loop {
            if let Some(read) = state.completions.pop_front() {
                return Some(read);
            }
            if state.completions_closed {
                return None;
            }
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return None;
                    }
                    let (next, _timed_out) =
                        wait_timeout_on(&self.shared.completions_available, state, deadline - now);
                    state = next;
                }
                // `timeout` overflowed the clock: wait effectively forever.
                None => state = wait_on(&self.shared.completions_available, state),
            }
        }
    }

    /// Requests queued but not yet picked up by a worker.
    pub fn pending(&self) -> usize {
        lock(&self.shared.state).queue.len()
    }

    /// Requests currently being read by a worker.
    ///
    /// Decremented only after the completion has been buffered, so
    /// `in_flight() == 0` guarantees every completed read is receivable.
    pub fn in_flight(&self) -> usize {
        lock(&self.shared.state).in_flight
    }

    /// Stops accepting requests, lets workers drain the queue, and joins them.
    ///
    /// Takes `&self`, so it can run concurrently with a parked
    /// [`wait`](Self::wait) (and with other shutdown calls). Idempotent.
    /// Completed reads remain available through [`poll`](Self::poll) and
    /// [`wait`](Self::wait) until drained. Blocks until the queued reads finish;
    /// see the module docs for the `Drop` caveat on stuck reads.
    pub fn shutdown(&self) {
        {
            let mut state = lock(&self.shared.state);
            state.shutdown = true;
        }
        self.shared.work_available.notify_all();

        // Hold the worker list while joining so a concurrent shutdown waits
        // for the pool to be joined instead of returning early.
        let mut workers = lock(&self.workers);
        for worker in workers.drain(..) {
            if worker.join().is_err() {
                // Read panics are recovered into `Err` completions, so a join
                // error means a bookkeeping invariant broke. Surface it in
                // debug builds; never swallow it silently in the type system.
                debug_assert!(false, "async asset streamer worker panicked");
            }
        }
        drop(workers);

        {
            let mut state = lock(&self.shared.state);
            state.completions_closed = true;
        }
        self.shared.completions_available.notify_all();
    }
}

impl Drop for AsyncStreamer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering as AtomicOrdering};
    use std::sync::mpsc;
    use std::sync::Barrier;
    use std::time::{Duration, Instant};

    /// Unique scratch directory removed on drop.
    ///
    /// Tests declare this before the streamer so the streamer (and therefore
    /// its workers) is dropped first and no worker can still be reading when
    /// the directory disappears.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "ow-asset-async-streamer-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, AtomicOrdering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Failure-detector deadline for latch and condvar waits.
    ///
    /// The waits below are condition-based: under load they simply take
    /// longer. This deadline exists only so a genuine lost wakeup or stuck
    /// read fails the test with the observed state instead of hanging it, so
    /// it is deliberately far beyond any plausible scheduling delay.
    const WATCHDOG: Duration = Duration::from_secs(60);

    /// Polls `condition` until it holds. A loaded machine only delays the
    /// condition; reaching the watchdog means the condition never will, so
    /// the panic reports `observed` instead of a bare timeout.
    fn wait_until(
        what: &str,
        mut condition: impl FnMut() -> bool,
        mut observed: impl FnMut() -> String,
    ) {
        let deadline = Instant::now() + WATCHDOG;
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "{what} did not happen within {WATCHDOG:?}; observed {}",
                observed()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Blocks for the next completion with the shared watchdog, naming the
    /// streamer state if none ever arrives.
    fn next_completion(streamer: &AsyncStreamer) -> CompletedRead {
        streamer.wait_timeout(WATCHDOG).unwrap_or_else(|| {
            panic!(
                "no completion within {WATCHDOG:?}; pending={}, in_flight={}",
                streamer.pending(),
                streamer.in_flight()
            )
        })
    }

    /// One-shot gate for the injected reader: reads of `path` block until
    /// [`Gate::release`] is called, while [`Gate::wait_started`] observes how
    /// many have entered. Other paths are read normally.
    struct Gate {
        path: PathBuf,
        started: (Mutex<usize>, Condvar),
        release: (Mutex<bool>, Condvar),
    }

    impl Gate {
        fn new(path: PathBuf) -> Arc<Self> {
            Arc::new(Self {
                path,
                started: (Mutex::new(0), Condvar::new()),
                release: (Mutex::new(false), Condvar::new()),
            })
        }

        fn hook(self: &Arc<Self>) -> TestReader {
            let gate = Arc::clone(self);
            Arc::new(move |path: &Path| match gate.try_read(path) {
                Some(result) => result,
                None => std::fs::read(path),
            })
        }

        /// Serves a read of the gated path, or returns `None` for other paths
        /// so a test can chain several gates before falling back to a real
        /// read. A gated read blocks until [`Gate::release`] and then returns
        /// the file's contents.
        fn try_read(&self, path: &Path) -> Option<std::io::Result<Vec<u8>>> {
            if path != self.path {
                return None;
            }
            {
                let mut started = lock(&self.started.0);
                *started += 1;
                self.started.1.notify_all();
            }
            let mut released = lock(&self.release.0);
            while !*released {
                released = self
                    .release
                    .1
                    .wait(released)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            Some(std::fs::read(&self.path))
        }

        fn wait_started(&self, expected: usize) {
            let mut started = lock(&self.started.0);
            let deadline = Instant::now() + WATCHDOG;
            while *started < expected {
                let now = Instant::now();
                assert!(
                    now < deadline,
                    "gated read did not start: saw {} of {expected} within {WATCHDOG:?}",
                    *started
                );
                let (next, _) = self
                    .started
                    .1
                    .wait_timeout(started, deadline - now)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                started = next;
            }
        }

        fn release(&self) {
            *lock(&self.release.0) = true;
            self.release.1.notify_all();
        }
    }

    /// Releases a gate when dropped.
    ///
    /// A failed assertion in a gated test unwinds before the explicit
    /// [`Gate::release`], and dropping the streamer joins its workers - which
    /// are parked on that gate. The guard turns that deadlock into an ordinary
    /// test failure. Declare it after the streamer so it drops first.
    struct ReleaseGateOnDrop(Arc<Gate>);

    impl Drop for ReleaseGateOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    #[test]
    fn reads_every_submitted_file_exactly_once() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(4);
        let mut expected = HashMap::new();

        for id in 0..32 {
            let path = dir.path().join(format!("read-{id}.bin"));
            let data = format!("payload-{id}").into_bytes();
            std::fs::write(&path, &data).unwrap();
            assert!(streamer.submit(ReadRequest::new(id, path.clone(), id as f32)));
            expected.insert(id, (path, data));
        }

        streamer.shutdown();
        let completed = streamer.poll();
        assert_eq!(completed.len(), expected.len());

        let mut seen = HashSet::new();
        for read in completed {
            assert!(
                seen.insert(read.id),
                "id {} completed more than once",
                read.id
            );
            let (path, data) = expected.get(&read.id).expect("unknown id");
            assert_eq!(&read.path, path);
            assert_eq!(read.result.unwrap(), *data);
        }
        assert_eq!(seen.len(), expected.len());
    }

    /// Priority ordering is only observable while every worker is busy. The
    /// injected reader parks the single worker on the gate, so the ordering
    /// below is deterministic instead of depending on a large file and timing.
    #[test]
    fn higher_priority_finishes_before_lower_priority_queued_behind_busy_workers() {
        let dir = TempDir::new();
        let gate_path = dir.path().join("gate.bin");
        std::fs::write(&gate_path, b"gate").unwrap();
        let gate = Gate::new(gate_path.clone());
        let low = dir.path().join("low.bin");
        std::fs::write(&low, b"low").unwrap();
        let high = dir.path().join("high.bin");
        std::fs::write(&high, b"high").unwrap();

        let streamer = AsyncStreamer::new(1);
        *lock(&streamer.shared.read_hook) = Some(gate.hook());
        assert!(streamer.submit(ReadRequest::new(0, gate_path, ReadPriority::Low)));
        gate.wait_started(1);

        // Submitted while the only worker is busy with the gate read.
        for id in 1..=32 {
            assert!(streamer.submit(ReadRequest::new(id, low.clone(), 0.0_f32)));
        }
        assert!(streamer.submit(ReadRequest::new(999, high, 100.0_f32)));

        gate.release();
        streamer.shutdown();
        let completed = streamer.poll();
        assert_eq!(completed.len(), 34);
        assert_eq!(completed[0].id, 0, "gate read should finish first");
        assert_eq!(
            completed[1].id, 999,
            "highest priority request should be read before queued lower priority work"
        );
    }

    #[test]
    fn missing_file_yields_an_error_instead_of_panicking() {
        let dir = TempDir::new();
        let missing = dir.path().join("missing.bin");
        let streamer = AsyncStreamer::new(2);
        assert!(streamer.submit(ReadRequest::new(7, missing.clone(), ReadPriority::Normal)));

        streamer.shutdown();
        let completed = streamer.poll();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].id, 7);
        assert_eq!(completed[0].path, missing);
        assert!(completed[0].result.is_err());
    }

    #[test]
    fn shutdown_drains_queued_reads_and_joins_workers() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(3);
        for id in 0..64 {
            let path = dir.path().join(format!("drain-{id}.bin"));
            std::fs::write(&path, format!("{id}")).unwrap();
            assert!(streamer.submit(ReadRequest::new(id, path, id as f32)));
        }

        streamer.shutdown();
        let completed = streamer.poll();
        assert_eq!(completed.len(), 64);
        assert!(completed.iter().all(|read| read.result.is_ok()));
        assert_eq!(streamer.pending(), 0);
        assert_eq!(streamer.in_flight(), 0);
        assert!(!streamer.submit(ReadRequest::new(64, dir.path().join("late.bin"), 1.0_f32)));
        streamer.shutdown(); // Idempotent.
    }

    #[test]
    fn queue_orders_by_priority_then_submission_sequence() {
        let mut queue = BinaryHeap::new();
        for (id, priority, sequence) in [(1, 1.0, 0), (2, 5.0, 1), (3, 1.0, 2), (4, 5.0, 3)] {
            queue.push(QueuedRequest {
                request: ReadRequest {
                    id,
                    path: PathBuf::from("unused"),
                    priority,
                },
                sequence,
            });
        }

        let order: Vec<u64> = std::iter::from_fn(|| queue.pop())
            .map(|queued| queued.request.id)
            .collect();
        assert_eq!(order, vec![2, 4, 1, 3]);
    }

    /// A burst bigger than any plausible worker pool: every request must come
    /// back exactly once even though submitters race the workers' wakeups.
    /// All files exist before the burst starts, so submissions really do back
    /// up instead of being spread out by per-item file creation.
    #[test]
    fn burst_submission_of_1000_requests_completes_exactly_once_each() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(8);
        let mut expected = HashMap::new();

        for id in 0..1000u64 {
            let path = dir.path().join(format!("burst-{id}.bin"));
            let data = format!("burst-payload-{id}").into_bytes();
            std::fs::write(&path, &data).unwrap();
            expected.insert(id, (path, data));
        }
        for id in 0..1000u64 {
            let (path, _) = expected.get(&id).unwrap();
            assert!(streamer.submit(ReadRequest::new(id, path.clone(), (id % 4) as f32)));
        }

        let mut seen = HashSet::new();
        while seen.len() < expected.len() {
            let read = next_completion(&streamer);
            assert!(
                seen.insert(read.id),
                "id {} completed more than once",
                read.id
            );
            let (path, data) = expected.get(&read.id).expect("unknown id");
            assert_eq!(&read.path, path);
            assert_eq!(read.result.unwrap(), *data);
        }

        streamer.shutdown();
        assert!(
            streamer.poll().is_empty(),
            "no completion may be left behind after the burst"
        );
    }

    /// Multiple submitting threads share one handle while workers race them;
    /// every request still completes exactly once with the right contents.
    #[test]
    fn multi_submitter_burst_completes_exactly_once_each() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(8);
        let total = 400u64;
        let mut expected = HashMap::new();
        for id in 0..total {
            let path = dir.path().join(format!("multi-{id}.bin"));
            let data = format!("multi-payload-{id}").into_bytes();
            std::fs::write(&path, &data).unwrap();
            expected.insert(id, (path, data));
        }

        std::thread::scope(|scope| {
            for submitter in 0..4u64 {
                let streamer = &streamer;
                let expected = &expected;
                scope.spawn(move || {
                    for id in (submitter..total).step_by(4) {
                        let (path, _) = expected.get(&id).unwrap();
                        assert!(streamer
                            .submit(ReadRequest::new(id, path.clone(), (id % 4) as f32)));
                    }
                });
            }
        });

        let mut seen = HashSet::new();
        while seen.len() < expected.len() {
            let read = next_completion(&streamer);
            assert!(seen.insert(read.id), "id {} completed more than once", read.id);
            let (path, data) = expected.get(&read.id).expect("unknown id");
            assert_eq!(&read.path, path);
            assert_eq!(read.result.unwrap(), *data);
        }
        streamer.shutdown();
    }

    /// With every worker parked on the gate, the queue really backs up. This
    /// exercises the deep-queue drain path and the plain one-notify-per-submit
    /// wakeup policy (no idle/wake token accounting).
    #[test]
    fn burst_against_busy_workers_forms_a_deep_queue_and_completes_exactly_once() {
        let dir = TempDir::new();
        let gate_path = dir.path().join("deep-gate.bin");
        std::fs::write(&gate_path, b"gate").unwrap();
        let gate = Gate::new(gate_path.clone());
        let streamer = AsyncStreamer::new(2);
        *lock(&streamer.shared.read_hook) = Some(gate.hook());

        assert!(streamer.submit(ReadRequest::new(0, gate_path.clone(), ReadPriority::Low)));
        assert!(streamer.submit(ReadRequest::new(1, gate_path, ReadPriority::Low)));
        gate.wait_started(2);

        let mut expected = HashMap::new();
        for id in 2..202u64 {
            let path = dir.path().join(format!("deep-{id}.bin"));
            let data = format!("deep-payload-{id}").into_bytes();
            std::fs::write(&path, &data).unwrap();
            expected.insert(id, (path.clone(), data));
            assert!(streamer.submit(ReadRequest::new(id, path, (id % 4) as f32)));
        }
        assert!(
            streamer.pending() > 2,
            "the queue should be deeper than the worker pool, got {}",
            streamer.pending()
        );

        gate.release();
        let mut seen = HashSet::new();
        while seen.len() < 202 {
            let read = next_completion(&streamer);
            assert!(seen.insert(read.id), "id {} completed more than once", read.id);
            if read.id < 2 {
                assert_eq!(read.result.unwrap(), b"gate".to_vec());
            } else {
                let (path, data) = expected.get(&read.id).expect("unknown id");
                assert_eq!(&read.path, path);
                assert_eq!(read.result.unwrap(), *data);
            }
        }
        streamer.shutdown();
        assert!(streamer.poll().is_empty());
    }

    /// A caller parked on the completion wait must be woken by a worker, not
    /// by a polling loop.
    #[test]
    fn parked_caller_is_woken_by_a_completion() {
        let dir = TempDir::new();
        let path = dir.path().join("parked.bin");
        std::fs::write(&path, b"parked").unwrap();
        let streamer = AsyncStreamer::new(1);

        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| streamer.wait_timeout(WATCHDOG));
            // Let the waiter actually park before submitting; without the
            // pause the completion would merely be buffered, not a wakeup.
            std::thread::sleep(Duration::from_millis(20));
            assert!(streamer.submit(ReadRequest::new(42, path, ReadPriority::High)));

            let read = waiter
                .join()
                .expect("waiter panicked")
                .expect("completion within timeout");
            assert_eq!(read.id, 42);
            assert_eq!(read.result.unwrap(), b"parked".to_vec());
        });

        streamer.shutdown();
    }

    /// The blocking wait returns as soon as a read finishes and times out (not
    /// hangs) when there is nothing left to deliver.
    #[test]
    fn wait_timeout_returns_promptly_then_times_out_when_idle() {
        let dir = TempDir::new();
        let path = dir.path().join("timed.bin");
        std::fs::write(&path, b"timed").unwrap();
        let streamer = AsyncStreamer::new(2);
        assert!(streamer.submit(ReadRequest::new(5, path, ReadPriority::Normal)));

        let started = Instant::now();
        let read = streamer
            .wait_timeout(Duration::from_secs(10))
            .expect("completion");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "blocking wait should return as soon as the read completes"
        );
        assert_eq!(read.id, 5);

        assert!(
            streamer.wait_timeout(Duration::from_millis(10)).is_none(),
            "an idle streamer must time out instead of returning a read"
        );
        streamer.shutdown();
    }

    /// After shutdown the channel is closed: buffered completions drain first,
    /// then `wait` returns `None` forever instead of blocking.
    #[test]
    fn wait_drains_completions_after_shutdown_then_returns_none() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(3);
        for id in 0..32 {
            let path = dir.path().join(format!("wait-drain-{id}.bin"));
            std::fs::write(&path, format!("{id}")).unwrap();
            assert!(streamer.submit(ReadRequest::new(id, path, id as f32)));
        }

        streamer.shutdown();
        let mut seen = HashSet::new();
        while let Some(read) = streamer.wait() {
            assert!(seen.insert(read.id));
            assert!(read.result.is_ok());
        }
        assert_eq!(seen.len(), 32);
        assert!(
            streamer.wait().is_none(),
            "a closed and drained streamer keeps returning None"
        );
    }

    /// F1 regression: a parked `wait` must not hold the completion state lock,
    /// so `poll` returns immediately and a second `wait_timeout` still honors
    /// its own deadline.
    #[test]
    fn poll_and_wait_timeout_are_not_blocked_by_a_parked_wait() {
        let dir = TempDir::new();
        let path = dir.path().join("after-wait.bin");
        std::fs::write(&path, b"after").unwrap();
        let streamer = Arc::new(AsyncStreamer::new(2));

        let waiter = {
            let streamer = Arc::clone(&streamer);
            std::thread::spawn(move || streamer.wait_timeout(Duration::from_secs(30)))
        };
        // Give the waiter time to park.
        std::thread::sleep(Duration::from_millis(50));

        let (polled_tx, polled_rx) = mpsc::channel();
        {
            let streamer = Arc::clone(&streamer);
            std::thread::spawn(move || {
                let _ = polled_tx.send(streamer.poll());
            });
        }
        let polled = polled_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("poll must not block behind a parked wait");
        assert!(polled.is_empty());

        let started = Instant::now();
        assert!(
            streamer.wait_timeout(Duration::from_millis(150)).is_none(),
            "an idle streamer times out even with another waiter parked"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "wait_timeout must honour its deadline while another waiter is parked"
        );

        assert!(streamer.submit(ReadRequest::new(1, path, ReadPriority::Normal)));
        let read = waiter.join().expect("waiter panicked").expect("completion");
        assert_eq!(read.id, 1);
        streamer.shutdown();
    }

    /// F2 regression: `shutdown(&self)` from another thread releases a parked
    /// `wait`, which drains what is left and returns `None`.
    #[test]
    fn shutdown_from_another_thread_releases_a_parked_wait() {
        let streamer = Arc::new(AsyncStreamer::new(2));
        let (result_tx, result_rx) = mpsc::channel();
        {
            let streamer = Arc::clone(&streamer);
            std::thread::spawn(move || {
                let _ = result_tx.send(streamer.wait());
            });
        }
        std::thread::sleep(Duration::from_millis(50));

        streamer.shutdown();
        assert!(result_rx
            .recv_timeout(WATCHDOG)
            .expect("wait should return after shutdown")
            .is_none());
    }

    /// F4 regression: once `in_flight()` reaches zero the completion must
    /// already be receivable through `poll`.
    #[test]
    fn a_completed_read_is_visible_before_in_flight_reaches_zero() {
        let dir = TempDir::new();
        let gate_path = dir.path().join("accounting-gate.bin");
        std::fs::write(&gate_path, b"gate").unwrap();
        let gate = Gate::new(gate_path.clone());
        let streamer = AsyncStreamer::new(1);
        *lock(&streamer.shared.read_hook) = Some(gate.hook());

        assert!(streamer.submit(ReadRequest::new(9, gate_path, ReadPriority::High)));
        gate.wait_started(1);
        assert_eq!(streamer.pending(), 0);
        assert_eq!(streamer.in_flight(), 1);

        gate.release();
        wait_until(
            "in-flight reads to drain",
            || streamer.in_flight() == 0,
            || format!("in_flight={}", streamer.in_flight()),
        );
        let completed = streamer.poll();
        assert_eq!(
            completed.len(),
            1,
            "the completion must be handed off before in_flight drops"
        );
        assert_eq!(completed[0].id, 9);
        streamer.shutdown();
    }

    /// F5 regression: a panicking read surfaces as an `Err` completion and the
    /// pool keeps serving work afterwards.
    #[test]
    fn panicking_read_completes_with_an_error_and_keeps_the_pool_usable() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(2);
        *lock(&streamer.shared.read_hook) = Some(Arc::new(
            |_path: &Path| -> std::io::Result<Vec<u8>> { panic!("injected read panic") },
        ));

        assert!(streamer.submit(ReadRequest::new(1, dir.path().join("boom.bin"), ReadPriority::High)));
        let read = next_completion(&streamer);
        assert_eq!(read.id, 1);
        assert!(
            read.result.is_err(),
            "a panicked read must surface as an error"
        );
        wait_until(
            "in-flight reads to drain",
            || streamer.in_flight() == 0,
            || format!("in_flight={}", streamer.in_flight()),
        );

        *lock(&streamer.shared.read_hook) = None;
        let path = dir.path().join("ok.bin");
        std::fs::write(&path, b"ok").unwrap();
        assert!(streamer.submit(ReadRequest::new(2, path, ReadPriority::Normal)));
        let read = next_completion(&streamer);
        assert_eq!(read.id, 2);
        assert_eq!(read.result.unwrap(), b"ok".to_vec());
        streamer.shutdown();
    }

    /// F5 regression: a poisoned state lock is recovered instead of cascading.
    #[test]
    fn poisoned_state_lock_is_recovered_instead_of_cascading() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(1);
        let poison = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = streamer.shared.state.lock().expect("fresh lock");
            panic!("poison the streamer state on purpose");
        }));
        assert!(poison.is_err());
        assert!(streamer.shared.state.is_poisoned());

        let path = dir.path().join("after-poison.bin");
        std::fs::write(&path, b"alive").unwrap();
        assert!(streamer.submit(ReadRequest::new(3, path, ReadPriority::Normal)));
        let read = next_completion(&streamer);
        assert_eq!(read.id, 3);
        assert_eq!(read.result.unwrap(), b"alive".to_vec());
        streamer.shutdown();
    }

    /// F6 regression: a bounded pending queue rejects with `Full` until space
    /// frees up.
    ///
    /// Every wait is a latch or a condition: the worker's own entry into the
    /// queued read proves the slot was freed, so a slow machine only delays
    /// the test instead of failing it.
    #[test]
    fn bounded_capacity_rejects_until_space_is_available() {
        let dir = TempDir::new();
        let gate_path = dir.path().join("capacity-gate.bin");
        std::fs::write(&gate_path, b"gate").unwrap();
        let queued = dir.path().join("queued.bin");
        std::fs::write(&queued, b"queued").unwrap();
        let gate = Gate::new(gate_path.clone());
        // The queued read is gated as well: the worker entering it is exactly
        // the moment the pending slot is free again.
        let queued_gate = Gate::new(queued.clone());
        let streamer = AsyncStreamer::new_with_capacity(1, 1);
        let hook: TestReader = {
            let gate = Arc::clone(&gate);
            let queued_gate = Arc::clone(&queued_gate);
            Arc::new(move |path: &Path| {
                if let Some(result) = gate.try_read(path) {
                    return result;
                }
                if let Some(result) = queued_gate.try_read(path) {
                    return result;
                }
                std::fs::read(path)
            })
        };
        *lock(&streamer.shared.read_hook) = Some(hook);
        // Declared after the streamer, so a failing assertion releases the
        // gates before `Drop` joins the workers parked on them.
        let _release_gate = ReleaseGateOnDrop(Arc::clone(&gate));
        let _release_queued = ReleaseGateOnDrop(Arc::clone(&queued_gate));

        // Occupy the only worker so the queue cannot drain while we probe.
        assert!(streamer.submit(ReadRequest::new(0, gate_path, ReadPriority::Low)));
        gate.wait_started(1);

        assert!(streamer.submit(ReadRequest::new(1, queued.clone(), ReadPriority::Normal)));
        assert_eq!(streamer.pending(), 1, "the bounded queue is exactly full");
        assert_eq!(
            streamer.try_submit(ReadRequest::new(2, queued.clone(), ReadPriority::Normal)),
            Err(SubmitError::Full),
            "a full bounded queue must reject with the typed Full error"
        );

        gate.release();
        queued_gate.wait_started(1);
        assert_eq!(streamer.pending(), 0, "the worker must have freed the slot");
        assert_eq!(
            streamer.try_submit(ReadRequest::new(3, queued, ReadPriority::Normal)),
            Ok(()),
            "freed capacity must accept the next request"
        );

        queued_gate.release();
        streamer.shutdown();
        let mut completed = streamer.poll();
        assert_eq!(streamer.pending(), 0, "queue must be empty after shutdown");
        assert_eq!(streamer.in_flight(), 0, "in-flight accounting must be exact");
        completed.sort_by_key(|read| read.id);
        let ids: Vec<u64> = completed.iter().map(|read| read.id).collect();
        assert_eq!(
            ids,
            vec![0, 1, 3],
            "every accepted read must complete exactly once"
        );
        for read in &completed {
            let expected: &[u8] = if read.id == 0 { b"gate" } else { b"queued" };
            assert_eq!(
                read.result.as_deref(),
                Ok(expected),
                "payload for id {}",
                read.id
            );
        }
        assert!(streamer.poll().is_empty(), "no completion may be left behind");
    }

    /// F7 regression: duplicate ids are disambiguated by the echoed
    /// submission sequence.
    #[test]
    fn completions_carry_the_submission_sequence_for_duplicate_ids() {
        let dir = TempDir::new();
        let first = dir.path().join("dup-first.bin");
        let second = dir.path().join("dup-second.bin");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let streamer = AsyncStreamer::new(2);
        assert!(streamer.submit(ReadRequest::new(7, first.clone(), ReadPriority::Normal)));
        assert!(streamer.submit(ReadRequest::new(7, second.clone(), ReadPriority::Normal)));

        streamer.shutdown();
        let completed = streamer.poll();
        assert_eq!(completed.len(), 2);
        let mut by_sequence: Vec<_> = completed
            .into_iter()
            .map(|read| (read.sequence, read.path, read.result.unwrap()))
            .collect();
        by_sequence.sort_by_key(|(sequence, ..)| *sequence);
        assert_eq!(by_sequence[0].0, 0);
        assert_eq!(by_sequence[1].0, 1);
        assert_eq!(by_sequence[0].1, first);
        assert_eq!(by_sequence[0].2, b"first".to_vec());
        assert_eq!(by_sequence[1].1, second);
        assert_eq!(by_sequence[1].2, b"second".to_vec());
    }

    /// F8 regression: `NaN`/infinite weights are sanitized before queueing so
    /// a `NaN` request cannot outrank `Critical`.
    #[test]
    fn non_finite_priorities_are_sanitized_before_queueing() {
        assert_eq!(sanitize_priority(f32::NAN), 0.0);
        assert_eq!(sanitize_priority(f32::INFINITY), f32::MAX);
        assert_eq!(sanitize_priority(f32::NEG_INFINITY), f32::MIN);
        assert_eq!(sanitize_priority(-3.5), -3.5);
        assert_eq!(sanitize_priority(2.0), 2.0);

        let dir = TempDir::new();
        let gate_path = dir.path().join("priority-gate.bin");
        std::fs::write(&gate_path, b"gate").unwrap();
        let gate = Gate::new(gate_path.clone());
        let streamer = AsyncStreamer::new(1);
        *lock(&streamer.shared.read_hook) = Some(gate.hook());
        assert!(streamer.submit(ReadRequest::new(0, gate_path, ReadPriority::Low)));
        gate.wait_started(1);

        assert!(streamer.submit(ReadRequest::new(1, dir.path().join("nan.bin"), f32::NAN)));
        assert!(streamer.submit(ReadRequest::new(2, dir.path().join("inf.bin"), f32::INFINITY)));
        {
            let state = lock(&streamer.shared.state);
            let mut priorities: Vec<f32> =
                state.queue.iter().map(|queued| queued.request.priority).collect();
            priorities.sort_by(f32::total_cmp);
            assert_eq!(priorities, vec![0.0, f32::MAX]);
        }
        gate.release();
        streamer.shutdown();
    }

    /// F10 regression: pool sizes are clamped into a sane range.
    #[test]
    fn worker_count_is_clamped_to_a_sane_range() {
        assert_eq!(clamped_worker_count(0), 1);
        assert_eq!(clamped_worker_count(3), 3);
        assert_eq!(clamped_worker_count(usize::MAX), MAX_WORKERS);
    }

    /// F10 regression: `new(0)` still spawns one worker and reads.
    #[test]
    fn zero_workers_is_clamped_to_one_and_still_reads() {
        let dir = TempDir::new();
        let path = dir.path().join("zero.bin");
        std::fs::write(&path, b"zero").unwrap();
        let streamer = AsyncStreamer::new(0);
        assert!(streamer.submit(ReadRequest::new(1, path, ReadPriority::Normal)));
        let read = next_completion(&streamer);
        assert_eq!(read.result.unwrap(), b"zero".to_vec());
        streamer.shutdown();
    }

    /// F10 regression: the submission sequence wraps instead of panicking
    /// under the state lock.
    #[test]
    fn sequence_wraps_without_panicking_under_the_lock() {
        let dir = TempDir::new();
        let streamer = AsyncStreamer::new(1);
        {
            let mut state = lock(&streamer.shared.state);
            state.next_sequence = u64::MAX;
        }
        let path = dir.path().join("wrap.bin");
        std::fs::write(&path, b"wrap").unwrap();
        assert!(streamer.submit(ReadRequest::new(1, path, ReadPriority::Normal)));
        {
            let state = lock(&streamer.shared.state);
            assert_eq!(
                state.next_sequence, 0,
                "wrapping is the documented overflow policy"
            );
        }
        streamer.shutdown();
        assert_eq!(streamer.poll().len(), 1);
    }

    /// Deterministic SplitMix64 generator for the stress test: a fixed seed
    /// makes every scheduling decision reproducible from run to run.
    struct StressRng(u64);

    impl StressRng {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, bound: usize) -> usize {
            assert!(bound > 0, "bound must be positive");
            (self.next_u64() % bound as u64) as usize
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.next_u64() % 100 < percent
        }

        fn priority(&mut self) -> f32 {
            match self.below(8) {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                3 => 0.0,
                4 => 0.5,
                5 => 1.0,
                6 => 2.0,
                _ => (self.next_u64() % 10_000) as f32 / 100.0 - 50.0,
            }
        }
    }

    /// Condvar latch for the stress reader: gated reads park until
    /// [`StressGate::release`], and the test waits for a given number of
    /// entrants on a condvar instead of sleeping.
    struct StressGate {
        started: (Mutex<usize>, Condvar),
        released: (Mutex<bool>, Condvar),
    }

    impl StressGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                started: (Mutex::new(0), Condvar::new()),
                released: (Mutex::new(false), Condvar::new()),
            })
        }

        fn enter_and_wait(&self) {
            {
                let mut started = lock(&self.started.0);
                *started += 1;
                self.started.1.notify_all();
            }
            let mut released = lock(&self.released.0);
            while !*released {
                released = self
                    .released
                    .1
                    .wait(released)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn wait_started(&self, expected: usize) {
            let mut started = lock(&self.started.0);
            while *started < expected {
                started = self
                    .started
                    .1
                    .wait(started)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn release(&self) {
            *lock(&self.released.0) = true;
            self.released.1.notify_all();
        }
    }

    #[derive(Default)]
    struct SubmitterOutcome {
        accepted: Vec<u64>,
        full_refusals: u32,
        shutdown_refusals: u32,
    }

    struct StressOutcome {
        submitters: Vec<SubmitterOutcome>,
        completions: Vec<CompletedRead>,
    }

    /// Tries to submit until the request is accepted or refused, yielding while
    /// a bounded queue is full. After `max_full_retries` refusals it reports the
    /// typed `Full` refusal instead of spinning forever (which would deadlock
    /// against workers parked on the gate).
    fn submit_retrying(
        streamer: &AsyncStreamer,
        request: &ReadRequest,
        max_full_retries: u32,
    ) -> (Result<(), SubmitError>, u32) {
        let mut full = 0u32;
        loop {
            match streamer.try_submit(request.clone()) {
                Ok(()) => return (Ok(()), full),
                Err(SubmitError::Full) => {
                    full += 1;
                    if full > max_full_retries {
                        return (Err(SubmitError::Full), full);
                    }
                    std::thread::yield_now();
                }
                Err(SubmitError::Shutdown) => return (Err(SubmitError::Shutdown), full),
            }
        }
    }

    /// One bounded stress round: submitters, pollers, blocking waiters, a
    /// worker-panic job, a shutdown racing all of them, and a deliberately
    /// poisoned mutex. Every blocking point is a latch or condvar; the only
    /// timeouts are the fixed read/join deadlines.
    fn stress_iteration(seed: u64) {
        let dir = TempDir::new();
        let mut rng = StressRng::new(seed);
        let worker_count = 1 + rng.below(4);
        let capacity = if rng.chance(50) {
            Some(1 + rng.below(4))
        } else {
            None
        };
        let submitter_count = 2 + rng.below(3);
        let per_submitter = 8 + rng.below(12);
        let poller_count = 2;
        let waiter_count = 2;

        let streamer = match capacity {
            Some(capacity) => AsyncStreamer::new_with_capacity(worker_count, capacity),
            None => AsyncStreamer::new(worker_count),
        };

        let gate = StressGate::new();
        let gate_path = dir.path().join("stress-gate.bin");
        let panic_path = dir.path().join("stress-panic.bin");
        {
            let gate = Arc::clone(&gate);
            let gate_path = gate_path.clone();
            let panic_path = panic_path.clone();
            *lock(&streamer.shared.read_hook) = Some(Arc::new(move |path: &Path| {
                if path == panic_path {
                    panic!("stress-injected worker panic");
                }
                if path == gate_path {
                    gate.enter_and_wait();
                }
                Ok(path.to_string_lossy().into_owned().into_bytes())
            }));
        }

        // Park every worker on the gate so submissions really queue up and
        // shutdown has in-flight reads to wait for.
        let mut direct_ids = Vec::new();
        for index in 0..worker_count {
            let id = index as u64;
            direct_ids.push(id);
            let (submitted, _) = submit_retrying(
                &streamer,
                &ReadRequest::new(id, gate_path.clone(), ReadPriority::Low),
                5_000_000,
            );
            assert_eq!(submitted, Ok(()), "gate request must be accepted");
            gate.wait_started(index + 1);
        }

        // A designated job whose read panics: the worker must surface it as an
        // `Err` completion and keep serving the rest of the pool.
        const PANIC_ID: u64 = 999_999;
        direct_ids.push(PANIC_ID);
        let (submitted, _) = submit_retrying(
            &streamer,
            &ReadRequest::new(PANIC_ID, panic_path.clone(), ReadPriority::Critical),
            5_000_000,
        );
        assert_eq!(submitted, Ok(()), "panic request must be accepted");

        let start = Barrier::new(submitter_count + poller_count + waiter_count + 3);
        let mid = Barrier::new(submitter_count + 1);
        let stop = AtomicBool::new(false);
        let shutdown_started = (Mutex::new(false), Condvar::new());

        let outcome = std::thread::scope(|scope| {
            let dir_path = dir.path();
            let mut submitter_handles = Vec::new();
            for submitter in 0..submitter_count {
                let streamer = &streamer;
                let start = &start;
                let mid = &mid;
                let mut thread_rng = StressRng::new(
                    seed ^ (submitter as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                );
                submitter_handles.push(scope.spawn(move || {
                    start.wait();
                    let mut outcome = SubmitterOutcome::default();
                    for index in 0..per_submitter {
                        // The barrier is at a fixed point in the loop, never
                        // behind a retry: a full queue must not stop a
                        // submitter from reaching it (that would deadlock the
                        // gate release below).
                        if index == per_submitter / 2 {
                            mid.wait();
                        }
                        let id = 1000 + (submitter * per_submitter + index) as u64;
                        let request = ReadRequest::new(
                            id,
                            dir_path.join(format!("stress-{id}.bin")),
                            thread_rng.priority(),
                        );
                        let retry_budget = 500 + thread_rng.below(500) as u32;
                        match submit_retrying(streamer, &request, retry_budget) {
                            (Ok(()), _) => outcome.accepted.push(id),
                            (Err(SubmitError::Full), _) => outcome.full_refusals += 1,
                            (Err(SubmitError::Shutdown), _) => outcome.shutdown_refusals += 1,
                        }
                    }
                    outcome
                }));
            }

            let mut poller_handles = Vec::new();
            for _ in 0..poller_count {
                let streamer = &streamer;
                let stop = &stop;
                let start = &start;
                poller_handles.push(scope.spawn(move || {
                    start.wait();
                    let mut collected = Vec::new();
                    loop {
                        collected.extend(streamer.poll());
                        if stop.load(AtomicOrdering::SeqCst)
                            || lock(&streamer.shared.state).completions_closed
                        {
                            collected.extend(streamer.poll());
                            return collected;
                        }
                        std::thread::yield_now();
                    }
                }));
            }

            let mut waiter_handles = Vec::new();
            for _ in 0..waiter_count {
                let streamer = &streamer;
                let start = &start;
                waiter_handles.push(scope.spawn(move || {
                    start.wait();
                    let mut collected = Vec::new();
                    // Only exits when the stream is closed and drained, so a
                    // join proves no wakeup was lost.
                    while let Some(read) = streamer.wait() {
                        collected.push(read);
                    }
                    collected
                }));
            }

            let releaser = {
                let gate = Arc::clone(&gate);
                let start = &start;
                let (started, condvar) = (&shutdown_started.0, &shutdown_started.1);
                scope.spawn(move || {
                    start.wait();
                    let mut started = lock(started);
                    let deadline = Instant::now() + Duration::from_secs(20);
                    while !*started {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        let (next, _) = condvar
                            .wait_timeout(started, deadline - now)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        started = next;
                    }
                    drop(started);
                    gate.release();
                })
            };

            let shutdown = {
                let streamer = &streamer;
                let start = &start;
                let mid = &mid;
                let stop = &stop;
                let (started, condvar) = (&shutdown_started.0, &shutdown_started.1);
                scope.spawn(move || {
                    start.wait();
                    mid.wait();
                    {
                        let mut started = lock(started);
                        *started = true;
                        condvar.notify_all();
                    }
                    streamer.shutdown();
                    stop.store(true, AtomicOrdering::SeqCst);
                })
            };

            start.wait();

            // Poison the central locks while every other role is running: the
            // documented policy is recovery, never a cascading panic.
            let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = streamer
                    .shared
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                panic!("stress: deliberately poisoning the state mutex");
            }));
            assert!(poisoned.is_err(), "the deliberate poison panic must unwind");
            if rng.chance(50) {
                let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _guard = streamer
                        .workers
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    panic!("stress: deliberately poisoning the workers mutex");
                }));
                assert!(poisoned.is_err(), "the deliberate poison panic must unwind");
            }

            let submitters = submitter_handles
                .into_iter()
                .map(|handle| handle.join().expect("submitter thread panicked"))
                .collect();
            shutdown.join().expect("shutdown thread panicked");
            releaser.join().expect("releaser thread panicked");
            let mut completions = Vec::new();
            for handle in poller_handles {
                completions.extend(handle.join().expect("poller thread panicked"));
            }
            for handle in waiter_handles {
                completions.extend(handle.join().expect("waiter thread panicked"));
            }

            StressOutcome {
                submitters,
                completions,
            }
        });

        let mut accepted_ids = direct_ids;
        for submitter in &outcome.submitters {
            accepted_ids.extend(submitter.accepted.iter().copied());
            assert_eq!(
                submitter.accepted.len()
                    + submitter.full_refusals as usize
                    + submitter.shutdown_refusals as usize,
                per_submitter,
                "every attempted submission is either accepted or typed-refused"
            );
        }
        accepted_ids.sort_unstable();
        let accepted: HashSet<u64> = accepted_ids.iter().copied().collect();
        assert_eq!(accepted.len(), accepted_ids.len(), "an id was accepted twice");

        // Sequences are assigned once per accepted submission, so a sorted
        // completion list must be exactly 0..accepted: nothing lost, nothing
        // duplicated, no completion invented.
        let mut sequences: Vec<u64> = outcome
            .completions
            .iter()
            .map(|read| read.sequence)
            .collect();
        sequences.sort_unstable();
        assert_eq!(
            sequences,
            (0..accepted.len() as u64).collect::<Vec<_>>(),
            "every accepted request must complete exactly once"
        );

        let mut completed = HashSet::new();
        for read in &outcome.completions {
            assert!(
                completed.insert(read.id),
                "id {} completed more than once",
                read.id
            );
            assert!(
                accepted.contains(&read.id),
                "completion for never-accepted id {}",
                read.id
            );
            if read.id == PANIC_ID {
                let message = read
                    .result
                    .as_ref()
                    .expect_err("the designated panic job must complete as Err");
                assert!(
                    message.contains("panicked"),
                    "panic completion should describe the panic, got {message}"
                );
            } else {
                let expected = read.path.to_string_lossy().into_owned().into_bytes();
                let payload = read
                    .result
                    .as_ref()
                    .unwrap_or_else(|error| panic!("id {} failed: {error}", read.id));
                assert_eq!(payload, &expected, "payload for id {}", read.id);
            }
        }
        assert_eq!(completed, accepted, "every accepted request must complete");

        assert_eq!(streamer.pending(), 0, "queue must be empty after shutdown");
        assert_eq!(streamer.in_flight(), 0, "in-flight accounting must be exact");
        assert!(streamer.poll().is_empty(), "no completion may be left behind");
        assert!(streamer.wait().is_none(), "a closed streamer returns None");
    }

    /// Whole-pipeline stress: multiple submitters race pollers and blocking
    /// waiters, a designated read panics in a worker, shutdown starts while
    /// submissions are still running, and a mutex is poisoned mid-flight -
    /// repeated over seeded iterations. Each iteration runs under a bounded
    /// watchdog so a deadlock fails the test instead of hanging it.
    #[test]
    fn concurrent_stress_with_panic_shutdown_race_and_poisoning_stays_exact() {
        const ITERATIONS: u64 = 8;
        let mut rng = StressRng::new(0x5EED_0A55_3E7F_0001);
        for iteration in 0..ITERATIONS {
            let seed = rng.next_u64();
            let (done_tx, done_rx) = mpsc::channel();
            let stress = std::thread::spawn(move || {
                stress_iteration(seed);
                let _ = done_tx.send(());
            });
            match done_rx.recv_timeout(Duration::from_secs(60)) {
                Ok(()) => stress.join().expect("stress iteration panicked"),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let payload = stress
                        .join()
                        .expect_err("stress thread must have panicked");
                    std::panic::resume_unwind(payload);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => panic!(
                    "stress iteration {iteration} did not finish within 60s: deadlock or lost wakeup"
                ),
            }
        }
    }
}
