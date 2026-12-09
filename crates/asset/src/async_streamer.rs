//! Prioritized asynchronous read queue for streaming assets off disk.
//!
//! [`AsyncStreamer`] owns a pool of named worker threads that pull requests
//! from a shared priority queue (highest priority first, FIFO within the same
//! priority) and read whole files with [`std::fs::read`]. Completed reads are
//! buffered in a channel until the caller drains them with
//! [`AsyncStreamer::poll`], blocks for them with [`AsyncStreamer::wait`], or
//! waits with a timeout via [`AsyncStreamer::wait_timeout`].
//!
//! Work distribution uses [`std::sync::Mutex`] and [`std::sync::Condvar`];
//! finished reads travel to the handle over a [`std::sync::mpsc`] channel, so
//! the module needs no `unsafe` and no extra dependencies. Archive-aware reads
//! (opening RPF/RSC7 containers per worker) can be layered on top later; this
//! version is intentionally file-based.
//!
//! [`AsyncStreamer::shutdown`] is graceful: workers finish everything already
//! in the queue before exiting, then the worker threads are joined. [`Drop`]
//! calls it, so dropping the streamer never leaves detached readers behind.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
    /// Identifier of the originating [`ReadRequest`].
    pub id: u64,
    /// File that was read.
    pub path: PathBuf,
    /// File contents, or a description of the I/O error.
    pub result: Result<Vec<u8>, String>,
}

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
        // `total_cmp` keeps the ordering deterministic even for NaN weights.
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
    /// Pending work and worker bookkeeping, signalled through `work_available`.
    queue: Mutex<QueueState>,
    /// Wakes parked workers when work arrives or the streamer shuts down.
    work_available: Condvar,
    /// Completed reads flow from the workers to the handle over this channel.
    /// The receiver lives behind a mutex so `poll`/`wait` can take `&self`.
    completions: Mutex<Receiver<CompletedRead>>,
}

#[derive(Default)]
struct QueueState {
    queue: BinaryHeap<QueuedRequest>,
    in_flight: usize,
    next_sequence: u64,
    /// Workers currently parked on `work_available` (or waking up from it).
    idle_workers: usize,
    /// Wakeups delivered to parked workers that have not reacquired the lock
    /// yet. Burst submissions use it to avoid signalling the same worker while
    /// another one is still asleep.
    wake_pending: usize,
    shutdown: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("async asset streamer lock poisoned")
}

fn worker_loop(shared: Arc<Shared>, completions: Sender<CompletedRead>) {
    loop {
        let request = {
            let mut state = lock(&shared.queue);
            loop {
                if let Some(queued) = state.queue.pop() {
                    state.in_flight += 1;
                    break queued.request;
                }
                if state.shutdown {
                    return;
                }
                state.idle_workers += 1;
                state = shared
                    .work_available
                    .wait(state)
                    .expect("async asset streamer condvar poisoned");
                state.idle_workers -= 1;
                state.wake_pending = state.wake_pending.saturating_sub(1);
            }
        };

        // The read happens outside every lock; only the bookkeeping is guarded.
        let result = std::fs::read(&request.path).map_err(|error| error.to_string());

        {
            let mut state = lock(&shared.queue);
            state.in_flight -= 1;
        }
        // The channel is unbounded and the receiver outlives the workers, so a
        // send can only fail if the handle was dropped mid-shutdown.
        let _ = completions.send(CompletedRead {
            id: request.id,
            path: request.path,
            result,
        });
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
    workers: Vec<JoinHandle<()>>,
}

impl AsyncStreamer {
    /// Spawns `worker_count` named worker threads (at least one).
    pub fn new(worker_count: usize) -> Self {
        let (completions, completed) = mpsc::channel();
        let shared = Arc::new(Shared {
            queue: Mutex::new(QueueState::default()),
            work_available: Condvar::new(),
            completions: Mutex::new(completed),
        });

        let worker_count = worker_count.max(1);
        let mut workers = Vec::with_capacity(worker_count);
        for index in 0..worker_count {
            let shared = Arc::clone(&shared);
            let completions = completions.clone();
            let worker = thread::Builder::new()
                .name(format!("ow-asset-streamer-{index}"))
                .spawn(move || worker_loop(shared, completions))
                .expect("failed to spawn async asset streamer worker");
            workers.push(worker);
        }
        // Only the workers keep senders alive; dropping ours lets the channel
        // disconnect once every worker has exited.
        drop(completions);

        Self { shared, workers }
    }

    /// Queues a request. Returns `false` when the streamer has been shut down.
    pub fn submit(&self, request: ReadRequest) -> bool {
        let mut state = lock(&self.shared.queue);
        if state.shutdown {
            return false;
        }
        let sequence = state.next_sequence;
        state.next_sequence += 1;
        state.queue.push(QueuedRequest { request, sequence });

        // Wake at most one parked worker per queued item, and never more than
        // the workers that are actually parked. A woken worker drains the queue
        // before parking again, so no wakeup can be lost: a worker only parks
        // after seeing the queue empty under this same lock, and a submission
        // that finds it empty afterwards signals a worker that is still parked.
        let parked = state.idle_workers.saturating_sub(state.wake_pending);
        let to_wake = parked.min(state.queue.len());
        for _ in 0..to_wake {
            self.shared.work_available.notify_one();
        }
        state.wake_pending += to_wake;
        true
    }

    /// Drains every read that has completed since the last call.
    pub fn poll(&self) -> Vec<CompletedRead> {
        let completions = lock(&self.shared.completions);
        let mut drained = Vec::new();
        while let Ok(read) = completions.try_recv() {
            drained.push(read);
        }
        drained
    }

    /// Blocks until one read completes and returns it.
    ///
    /// Returns `None` once the streamer has been shut down and every completed
    /// read has already been drained. While this call is blocked the completion
    /// receiver is held, so other drains on the same streamer must wait.
    pub fn wait(&self) -> Option<CompletedRead> {
        lock(&self.shared.completions).recv().ok()
    }

    /// Like [`wait`](Self::wait), but gives up after `timeout`.
    ///
    /// `None` means the timeout elapsed, or the streamer was shut down and
    /// every completion has already been drained.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<CompletedRead> {
        lock(&self.shared.completions)
            .recv_timeout(timeout)
            .ok()
    }

    /// Requests queued but not yet picked up by a worker.
    pub fn pending(&self) -> usize {
        lock(&self.shared.queue).queue.len()
    }

    /// Requests currently being read by a worker.
    pub fn in_flight(&self) -> usize {
        lock(&self.shared.queue).in_flight
    }

    /// Stops accepting requests, lets workers drain the queue, and joins them.
    ///
    /// Idempotent. Completed reads remain available through [`poll`](Self::poll)
    /// and [`wait`](Self::wait) until drained.
    pub fn shutdown(&mut self) {
        {
            let mut state = lock(&self.shared.queue);
            state.shutdown = true;
        }
        self.shared.work_available.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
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
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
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

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "condition not met before timeout"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn reads_every_submitted_file_exactly_once() {
        let dir = TempDir::new();
        let mut streamer = AsyncStreamer::new(4);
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
    /// gate file is large enough that the single worker cannot finish reading
    /// it during the handful of submissions that follow, so the assertion is
    /// effectively deterministic in practice. It is not a hard real-time
    /// guarantee: an extremely slow scheduler could let the gate complete
    /// early and weaken the observation, hence the generous gate size.
    #[test]
    fn higher_priority_finishes_before_lower_priority_queued_behind_busy_workers() {
        let dir = TempDir::new();
        let gate = dir.path().join("gate.bin");
        std::fs::write(&gate, vec![0u8; 32 * 1024 * 1024]).unwrap();
        let low = dir.path().join("low.bin");
        std::fs::write(&low, b"low").unwrap();
        let high = dir.path().join("high.bin");
        std::fs::write(&high, b"high").unwrap();

        let mut streamer = AsyncStreamer::new(1);
        assert!(streamer.submit(ReadRequest::new(0, gate, ReadPriority::Low)));
        wait_until(|| streamer.in_flight() == 1);

        // Submitted while the only worker is busy with the gate read.
        for id in 1..=32 {
            assert!(streamer.submit(ReadRequest::new(id, low.clone(), 0.0)));
        }
        assert!(streamer.submit(ReadRequest::new(999, high, 100.0)));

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
        let mut streamer = AsyncStreamer::new(2);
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
        let mut streamer = AsyncStreamer::new(3);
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
        assert!(!streamer.submit(ReadRequest::new(64, dir.path().join("late.bin"), 1.0)));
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
    #[test]
    fn burst_submission_of_1000_requests_completes_exactly_once_each() {
        let dir = TempDir::new();
        let mut streamer = AsyncStreamer::new(8);
        let mut expected = HashMap::new();

        for id in 0..1000u64 {
            let path = dir.path().join(format!("burst-{id}.bin"));
            let data = format!("burst-payload-{id}").into_bytes();
            std::fs::write(&path, &data).unwrap();
            expected.insert(id, (path.clone(), data));
            assert!(streamer.submit(ReadRequest::new(id, path, (id % 4) as f32)));
        }

        let mut seen = HashSet::new();
        while seen.len() < expected.len() {
            let read = streamer
                .wait_timeout(Duration::from_secs(30))
                .expect("all burst reads should complete");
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

    /// A caller parked on the completion wait must be woken by a worker, not
    /// by a polling loop.
    #[test]
    fn parked_caller_is_woken_by_a_completion() {
        let dir = TempDir::new();
        let path = dir.path().join("parked.bin");
        std::fs::write(&path, b"parked").unwrap();
        let mut streamer = AsyncStreamer::new(1);

        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| streamer.wait_timeout(Duration::from_secs(10)));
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
        let mut streamer = AsyncStreamer::new(2);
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
        let mut streamer = AsyncStreamer::new(3);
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
}
