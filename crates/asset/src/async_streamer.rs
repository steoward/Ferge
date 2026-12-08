//! Prioritized asynchronous read queue for streaming assets off disk.
//!
//! [`AsyncStreamer`] owns a pool of named worker threads that pull requests
//! from a shared priority queue (highest priority first, FIFO within the same
//! priority) and read whole files with [`std::fs::read`]. Completed reads are
//! buffered until the caller drains them with [`AsyncStreamer::poll`].
//!
//! Synchronization uses only [`std::sync::Mutex`] and [`std::sync::Condvar`],
//! so the module needs no `unsafe` and no extra dependencies. Archive-aware
//! reads (opening RPF/RSC7 containers per worker) can be layered on top later;
//! this version is intentionally file-based.
//!
//! [`AsyncStreamer::shutdown`] is graceful: workers finish everything already
//! in the queue before exiting, then the worker threads are joined. [`Drop`]
//! calls it, so dropping the streamer never leaves detached readers behind.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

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
    state: Mutex<State>,
    work_available: Condvar,
}

#[derive(Default)]
struct State {
    queue: BinaryHeap<QueuedRequest>,
    completed: Vec<CompletedRead>,
    in_flight: usize,
    next_sequence: u64,
    shutdown: bool,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().expect("async asset streamer lock poisoned")
}

fn worker_loop(shared: Arc<Shared>) {
    loop {
        let request = {
            let mut state = lock(&shared.state);
            loop {
                if let Some(queued) = state.queue.pop() {
                    state.in_flight += 1;
                    break queued.request;
                }
                if state.shutdown {
                    return;
                }
                state = shared
                    .work_available
                    .wait(state)
                    .expect("async asset streamer condvar poisoned");
            }
        };

        let result = std::fs::read(&request.path).map_err(|error| error.to_string());

        let mut state = lock(&shared.state);
        state.in_flight -= 1;
        state.completed.push(CompletedRead {
            id: request.id,
            path: request.path,
            result,
        });
    }
}

/// Multi-threaded, priority-ordered file read queue.
///
/// Requests are read by `worker_count` named worker threads. Results are
/// collected with [`poll`](Self::poll); [`shutdown`](Self::shutdown) drains the
/// queue, joins the workers, and is also invoked by [`Drop`].
pub struct AsyncStreamer {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl AsyncStreamer {
    /// Spawns `worker_count` named worker threads (at least one).
    pub fn new(worker_count: usize) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            work_available: Condvar::new(),
        });

        let worker_count = worker_count.max(1);
        let mut workers = Vec::with_capacity(worker_count);
        for index in 0..worker_count {
            let shared = Arc::clone(&shared);
            let worker = thread::Builder::new()
                .name(format!("ow-asset-streamer-{index}"))
                .spawn(move || worker_loop(shared))
                .expect("failed to spawn async asset streamer worker");
            workers.push(worker);
        }

        Self { shared, workers }
    }

    /// Queues a request. Returns `false` when the streamer has been shut down.
    pub fn submit(&self, request: ReadRequest) -> bool {
        let mut state = lock(&self.shared.state);
        if state.shutdown {
            return false;
        }
        let sequence = state.next_sequence;
        state.next_sequence += 1;
        state.queue.push(QueuedRequest { request, sequence });
        drop(state);
        self.shared.work_available.notify_one();
        true
    }

    /// Drains every read that has completed since the last call.
    pub fn poll(&self) -> Vec<CompletedRead> {
        std::mem::take(&mut lock(&self.shared.state).completed)
    }

    /// Requests queued but not yet picked up by a worker.
    pub fn pending(&self) -> usize {
        lock(&self.shared.state).queue.len()
    }

    /// Requests currently being read by a worker.
    pub fn in_flight(&self) -> usize {
        lock(&self.shared.state).in_flight
    }

    /// Stops accepting requests, lets workers drain the queue, and joins them.
    ///
    /// Idempotent. Completed reads remain available through [`poll`](Self::poll).
    pub fn shutdown(&mut self) {
        {
            let mut state = lock(&self.shared.state);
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
}
