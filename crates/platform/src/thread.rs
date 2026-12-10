//! Worker pool, joinable jobs and parallel-for.
//!
//! The pool is a persistent set of worker threads fed by an unbounded queue.
//! `submit` returns a [`JobHandle`] that can be waited on, and `parallel_for`
//! splits an index range across the workers while the calling thread also
//! processes indices.
//!
//! `parallel_for` waits for the *items* to finish, not for every helper job to
//! be scheduled. A caller that processed every index returns even while
//! helpers are still queued behind a saturated pool, so calls made from jobs,
//! from nested jobs, or from threads a worker spawned cannot deadlock. The
//! thread-local nesting flags below are a fast path (and a way to avoid
//! queueing recursive work), not the correctness mechanism. They are global
//! rather than per-pool: a nested call targeting a second pool runs inline,
//! which may serialize it but is always correct.
//!
//! A panic in a job is contained at the job boundary: workers survive, a
//! [`JobHandle`] always becomes complete and re-raises the panic in `wait`,
//! and `parallel_for` finishes all items before re-raising the first panic in
//! its caller.

use std::any::Any;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crossbeam::channel::{unbounded, Sender};
use parking_lot::{Condvar, Mutex};

type Job = Box<dyn FnOnce() + Send + 'static>;

thread_local! {
    /// True while this thread participates in a `parallel_for`. Nested calls
    /// run sequentially instead of queueing work that could never be scheduled.
    static IN_PARALLEL_FOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// True while this thread executes a job for a pool worker. Such a thread
    /// must never block on work queued to the pool it is part of: with a
    /// single worker that work could only run after the wait returns.
    static IS_POOL_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct ParallelScope;

impl ParallelScope {
    fn enter() -> Option<Self> {
        let nested = IN_PARALLEL_FOR.with(|flag| flag.get())
            || IS_POOL_WORKER.with(|flag| flag.get());
        if nested {
            None
        } else {
            IN_PARALLEL_FOR.with(|flag| flag.set(true));
            Some(Self)
        }
    }
}

impl Drop for ParallelScope {
    fn drop(&mut self) {
        IN_PARALLEL_FOR.with(|flag| flag.set(false));
    }
}

/// Restores the worker flag on drop, so a job running on a pool thread can
/// never leave the marker behind.
struct WorkerScope {
    previous: bool,
}

impl WorkerScope {
    fn enter() -> Self {
        let previous = IS_POOL_WORKER.with(|flag| flag.replace(true));
        Self { previous }
    }
}

impl Drop for WorkerScope {
    fn drop(&mut self) {
        let previous = self.previous;
        IS_POOL_WORKER.with(|flag| flag.set(previous));
    }
}

pub struct ThreadPool {
    workers: Vec<(std::thread::ThreadId, std::thread::JoinHandle<()>)>,
    sender: Option<Sender<Job>>,
    worker_count: usize,
}

/// Job state shared with a [`JobHandle`]. `panic` is the payload of the job's
/// panic, if it panicked; `wait` re-raises it in the waiting thread.
struct JobState {
    completed: bool,
    panic: Option<Box<dyn Any + Send>>,
}

struct JobDone {
    state: Mutex<JobState>,
    ready: Condvar,
}

impl JobDone {
    fn complete(&self, panic: Option<Box<dyn Any + Send>>) {
        let mut state = self.state.lock();
        state.completed = true;
        if state.panic.is_none() {
            state.panic = panic;
        }
        self.ready.notify_all();
    }

    fn wait(&self) {
        let mut state = self.state.lock();
        while !state.completed {
            self.ready.wait(&mut state);
        }
        if let Some(payload) = state.panic.take() {
            drop(state);
            resume_unwind(payload);
        }
    }

    fn is_done(&self) -> bool {
        self.state.lock().completed
    }
}

/// Completion handle returned by [`ThreadPool::submit`].
///
/// [`JobHandle::wait`] re-raises a panic from the job in the caller.
#[derive(Clone)]
pub struct JobHandle {
    done: Arc<JobDone>,
}

impl JobHandle {
    /// Blocks until the job has finished, re-raising its panic in this thread.
    ///
    /// The panic payload is delivered to the first waiter to observe it; other
    /// clones of the handle then return normally. Never call this from a pool
    /// worker for a job queued to the same pool: the waiting worker may be the
    /// only thread able to run it. Waiting on another pool's handle is fine.
    pub fn wait(&self) {
        self.done.wait();
    }

    pub fn is_done(&self) -> bool {
        self.done.is_done()
    }
}

/// Tracks finished `parallel_for` items, independent of how many helper jobs
/// the pool managed to schedule.
struct Completion {
    total: usize,
    done: AtomicUsize,
    waiters: Mutex<()>,
    ready: Condvar,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

impl Completion {
    fn new(total: usize) -> Self {
        Self {
            total,
            done: AtomicUsize::new(0),
            waiters: Mutex::new(()),
            ready: Condvar::new(),
            panic: Mutex::new(None),
        }
    }

    fn finish_item(&self) {
        let done = self.done.fetch_add(1, Ordering::AcqRel) + 1;
        if done >= self.total {
            // Locking before notifying closes the race between a waiter's
            // final count check and its sleep.
            let _guard = self.waiters.lock();
            self.ready.notify_all();
        }
    }

    fn record_panic(&self, payload: Box<dyn Any + Send>) {
        let mut panic = self.panic.lock();
        if panic.is_none() {
            *panic = Some(payload);
        }
    }

    fn wait(&self) {
        if self.done.load(Ordering::Acquire) >= self.total {
            return;
        }
        let mut guard = self.waiters.lock();
        while self.done.load(Ordering::Acquire) < self.total {
            self.ready.wait(&mut guard);
        }
    }

    fn take_panic(&self) -> Option<Box<dyn Any + Send>> {
        self.panic.lock().take()
    }
}

/// Counts an item as finished when it leaves scope, including while a panic
/// unwinds.
struct ItemGuard<'a> {
    completion: &'a Completion,
}

impl Drop for ItemGuard<'_> {
    fn drop(&mut self) {
        self.completion.finish_item();
    }
}

fn run_item<F: Fn(usize)>(f: &F, index: usize, completion: &Completion) {
    let _guard = ItemGuard { completion };
    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| f(index))) {
        completion.record_panic(payload);
    }
}

impl ThreadPool {
    pub fn new(num_threads: usize) -> Self {
        let num_threads = num_threads.max(1);
        let (sender, receiver): (Sender<Job>, _) = unbounded();
        let receiver = Arc::new(Mutex::new(receiver));
        let mut workers = Vec::with_capacity(num_threads);

        for _ in 0..num_threads {
            let receiver = Arc::clone(&receiver);
            let handle = std::thread::spawn(move || loop {
                let task = {
                    let rx = receiver.lock();
                    rx.recv()
                };
                match task {
                    Ok(job) => {
                        let _worker = WorkerScope::enter();
                        // A bad job must not kill the worker: submitted jobs
                        // record their own panic, plain `execute` jobs are
                        // contained here.
                        let _ = catch_unwind(AssertUnwindSafe(job));
                    }
                    Err(_) => break,
                }
            });
            workers.push((handle.thread().id(), handle));
        }

        Self {
            workers,
            sender: Some(sender),
            worker_count: num_threads,
        }
    }

    /// A pool sized to the machine, leaving one core for the main thread.
    pub fn with_available_parallelism() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        Self::new(cores.saturating_sub(1).max(1))
    }

    pub fn worker_count(&self) -> usize {
        self.worker_count
    }

    /// Queues a job. If no worker can receive it (the pool is shutting down)
    /// the job runs on the calling thread instead of being lost.
    pub fn execute<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let job: Job = Box::new(f);
        match &self.sender {
            Some(sender) => {
                if let Err(err) = sender.send(job) {
                    (err.into_inner())();
                }
            }
            None => job(),
        }
    }

    /// Queues a job and returns a handle for waiting on it.
    ///
    /// The handle is always signalled, even when the job panics; `wait` then
    /// re-raises the panic in the caller.
    pub fn submit<F>(&self, f: F) -> JobHandle
    where
        F: FnOnce() + Send + 'static,
    {
        let done = Arc::new(JobDone {
            state: Mutex::new(JobState {
                completed: false,
                panic: None,
            }),
            ready: Condvar::new(),
        });
        let signal = Arc::clone(&done);
        self.execute(move || {
            let result = catch_unwind(AssertUnwindSafe(f));
            signal.complete(result.err());
        });
        JobHandle { done }
    }

    /// Runs `f(0..count)` across the pool and blocks until every index has
    /// finished.
    ///
    /// Completion is counted per item, so the call returns as soon as the work
    /// is done even if helper jobs are still queued behind a saturated pool.
    /// A panic in one item does not cancel the rest: every index still runs
    /// exactly once and the first panic is re-raised in the caller afterwards.
    pub fn parallel_for<F>(&self, count: usize, f: F)
    where
        F: Fn(usize) + Send + Sync + 'static,
    {
        if count == 0 {
            return;
        }
        // Fast path: already inside a parallel region or on a pool worker, run
        // inline instead of queueing recursive helpers. It keeps the same
        // contract as the parallel path: every item runs, then the first panic
        // is re-raised.
        let Some(_scope) = ParallelScope::enter() else {
            let completion = Completion::new(count);
            for i in 0..count {
                run_item(&f, i, &completion);
            }
            if let Some(payload) = completion.take_panic() {
                resume_unwind(payload);
            }
            return;
        };

        let f = Arc::new(f);
        let next = Arc::new(AtomicUsize::new(0));
        let completion = Arc::new(Completion::new(count));

        for _ in 0..self.worker_count {
            let f = Arc::clone(&f);
            let next = Arc::clone(&next);
            let completion = Arc::clone(&completion);
            self.execute(move || {
                let _scope = ParallelScope::enter();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    run_item(&*f, i, &completion);
                }
            });
        }

        // The caller participates, guaranteeing progress even when every
        // worker is occupied by other jobs.
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= count {
                break;
            }
            run_item(&*f, i, &completion);
        }

        // Wait for the items themselves, not for helper jobs to be scheduled.
        completion.wait();

        if let Some(payload) = completion.take_panic() {
            resume_unwind(payload);
        }
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        // Closing the queue lets workers drain the remaining jobs and exit;
        // joining makes "pool dropped" mean "all queued work finished".
        self.sender.take();
        let current = std::thread::current().id();
        for (id, worker) in self.workers.drain(..) {
            if id == current {
                // The last reference was dropped on this worker itself (a job
                // captured an `Arc<ThreadPool>`). Joining would deadlock;
                // detaching is safe because the queue is already closed and
                // this thread exits after the current job.
                drop(worker);
            } else {
                let _ = worker.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn every_index_runs_exactly_once() {
        let pool = ThreadPool::new(3);
        let seen: Arc<Vec<AtomicU64>> = Arc::new((0..1000).map(|_| AtomicU64::new(0)).collect());
        let hits = Arc::clone(&seen);
        pool.parallel_for(1000, move |i| {
            hits[i].fetch_add(1, Ordering::Relaxed);
        });
        assert!(seen.iter().all(|slot| slot.load(Ordering::Relaxed) == 1));
    }

    #[test]
    fn job_handle_waits_for_completion() {
        let pool = ThreadPool::new(2);
        let flag = Arc::new(AtomicU64::new(0));
        let worker_flag = Arc::clone(&flag);
        let handle = pool.submit(move || {
            std::thread::sleep(std::time::Duration::from_millis(5));
            worker_flag.store(7, Ordering::Release);
        });
        handle.wait();
        assert_eq!(flag.load(Ordering::Acquire), 7);
        assert!(handle.is_done());
    }

    #[test]
    fn parallel_for_matches_a_sequential_sum() {
        let pool = ThreadPool::new(4);
        let total = Arc::new(AtomicU64::new(0));
        let acc = Arc::clone(&total);
        pool.parallel_for(10_000, move |i| {
            acc.fetch_add((i as u64) * 3, Ordering::Relaxed);
        });
        let expected: u64 = (0..10_000u64).map(|i| i * 3).sum();
        assert_eq!(total.load(Ordering::Relaxed), expected);
    }

    #[test]
    fn nested_parallel_for_does_not_deadlock() {
        let pool = Arc::new(ThreadPool::new(2));
        let inner = Arc::clone(&pool);
        pool.parallel_for(4, move |_| {
            inner.parallel_for(64, |_| {});
        });
    }

    #[test]
    fn zero_count_is_a_noop() {
        let pool = ThreadPool::new(2);
        let ran = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&ran);
        pool.parallel_for(0, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(ran.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn single_worker_pool_processes_everything() {
        let pool = ThreadPool::new(1);
        assert_eq!(pool.worker_count(), 1);
        let seen: Arc<Vec<AtomicU64>> = Arc::new((0..64).map(|_| AtomicU64::new(0)).collect());
        let hits = Arc::clone(&seen);
        pool.parallel_for(64, move |i| {
            hits[i].fetch_add(1, Ordering::Relaxed);
        });
        assert!(seen.iter().all(|slot| slot.load(Ordering::Relaxed) == 1));
    }

    #[test]
    fn zero_workers_is_clamped_to_one() {
        let pool = ThreadPool::new(0);
        assert_eq!(pool.worker_count(), 1);
        let ran = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&ran);
        pool.parallel_for(8, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(ran.load(Ordering::Relaxed), 8);
    }

    #[test]
    fn parallel_for_from_a_submitted_job_does_not_deadlock() {
        // Regression: on a one-worker pool the job runs on the only worker.
        // If `parallel_for` queued helper jobs and waited for them, nothing
        // could ever run them.
        let pool = Arc::new(ThreadPool::new(1));
        let inner = Arc::clone(&pool);
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = pool.submit(move || {
            let hits = Arc::new(AtomicU64::new(0));
            let counter = Arc::clone(&hits);
            inner.parallel_for(64, move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
            });
            sender.send(hits.load(Ordering::Relaxed)).unwrap();
        });
        let hits = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("parallel_for from a worker deadlocked");
        handle.wait();
        assert_eq!(hits, 64);
    }

    #[test]
    fn parallel_for_can_be_reused_and_handles_one_item() {
        let pool = ThreadPool::new(2);
        let total = Arc::new(AtomicU64::new(0));
        for _ in 0..5 {
            let acc = Arc::clone(&total);
            pool.parallel_for(1, move |i| {
                acc.fetch_add(i as u64 + 1, Ordering::Relaxed);
            });
        }
        assert_eq!(total.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn many_submitted_jobs_all_complete() {
        let pool = ThreadPool::new(3);
        let total = Arc::new(AtomicU64::new(0));
        let handles: Vec<_> = (0..32)
            .map(|_| {
                let acc = Arc::clone(&total);
                pool.submit(move || {
                    acc.fetch_add(1, Ordering::Relaxed);
                })
            })
            .collect();
        for handle in &handles {
            handle.wait();
        }
        assert!(handles.iter().all(JobHandle::is_done));
        assert_eq!(total.load(Ordering::Relaxed), 32);
    }

    #[test]
    fn available_parallelism_pool_has_a_worker() {
        let pool = ThreadPool::with_available_parallelism();
        assert!(pool.worker_count() >= 1);
    }

    /// Runs `f` on a helper thread so a regression deadlocks the helper (and
    /// fails after the timeout) instead of hanging the whole test process.
    fn with_watchdog<F>(label: &str, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(f));
            let _ = sender.send(());
            result
        });
        receiver
            .recv_timeout(std::time::Duration::from_secs(15))
            .unwrap_or_else(|_| panic!("{label} deadlocked"));
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(payload)) | Err(payload) => resume_unwind(payload),
        }
    }

    #[test]
    fn parallel_for_returns_when_the_work_is_done_even_if_helpers_are_stuck() {
        // Regression (F1): the caller must not wait for helper *scheduling*.
        // The only worker is blocked until after `parallel_for` returns.
        let pool = Arc::new(ThreadPool::new(1));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));

        let worker_gate = Arc::clone(&gate);
        let blocking = pool.submit(move || {
            let (lock, ready) = &*worker_gate;
            let mut open = lock.lock();
            while !*open {
                ready.wait(&mut open);
            }
        });
        // Give the worker time to pick up the blocking job.
        std::thread::sleep(std::time::Duration::from_millis(20));

        with_watchdog("parallel_for on a saturated pool", move || {
            let total = Arc::new(AtomicU64::new(0));
            let counter = Arc::clone(&total);
            pool.parallel_for(64, move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
            });
            assert_eq!(total.load(Ordering::Relaxed), 64);

            let (lock, ready) = &*gate;
            *lock.lock() = true;
            ready.notify_all();
            blocking.wait();
        });
    }

    #[test]
    fn parallel_for_from_a_thread_spawned_by_a_worker_does_not_deadlock() {
        // Regression (F2): thread-local flags do not propagate to a thread the
        // worker spawns, so completion must not depend on helper scheduling.
        let pool = Arc::new(ThreadPool::new(1));
        let inner = Arc::clone(&pool);
        let handle = pool.submit(move || {
            let spawned_pool = Arc::clone(&inner);
            std::thread::spawn(move || {
                let hits = Arc::new(AtomicU64::new(0));
                let counter = Arc::clone(&hits);
                spawned_pool.parallel_for(32, move |_| {
                    counter.fetch_add(1, Ordering::Relaxed);
                });
                assert_eq!(hits.load(Ordering::Relaxed), 32);
            })
            .join()
            .unwrap();
        });

        with_watchdog("parallel_for from a worker-spawned thread", move || {
            handle.wait()
        });
    }

    #[test]
    fn panic_in_a_parallel_item_is_reported_and_the_pool_survives() {
        // Regression (F3): a panicking item must still count as finished and
        // must not kill a worker.
        let pool = Arc::new(ThreadPool::new(2));
        let panicking_pool = Arc::clone(&pool);
        let result = catch_unwind(AssertUnwindSafe(move || {
            panicking_pool.parallel_for(16, |i| {
                if i == 3 {
                    panic!("item boom");
                }
            });
        }));
        assert!(result.is_err());

        let total = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&total);
        pool.parallel_for(100, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(total.load(Ordering::Relaxed), 100);
    }

    #[test]
    fn panicking_submitted_job_still_signals_its_handle() {
        let pool = ThreadPool::new(1);
        let handle = pool.submit(|| panic!("job boom"));
        let result = catch_unwind(AssertUnwindSafe({
            let handle = handle.clone();
            move || handle.wait()
        }));
        assert!(result.is_err());
        assert!(handle.is_done());

        // The pool is still usable.
        let flag = Arc::new(AtomicU64::new(0));
        let worker_flag = Arc::clone(&flag);
        pool.submit(move || worker_flag.store(1, Ordering::Release))
            .wait();
        assert_eq!(flag.load(Ordering::Acquire), 1);
    }

    #[test]
    fn panicking_execute_job_does_not_kill_the_worker() {
        let pool = ThreadPool::new(1);
        pool.execute(|| panic!("execute boom"));

        // A later job proves the worker survived the panic.
        let flag = Arc::new(AtomicU64::new(0));
        let worker_flag = Arc::clone(&flag);
        pool.submit(move || worker_flag.store(1, Ordering::Release))
            .wait();
        assert_eq!(flag.load(Ordering::Acquire), 1);
    }

    #[test]
    fn panic_in_the_calling_thread_does_not_brick_the_pool() {
        let pool = Arc::new(ThreadPool::new(1));
        let panicking_pool = Arc::clone(&pool);
        let result = catch_unwind(AssertUnwindSafe(move || {
            panicking_pool.parallel_for(8, |i| {
                if i == 0 {
                    panic!("caller boom");
                }
            });
        }));
        assert!(result.is_err());

        let total = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&total);
        pool.parallel_for(8, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(total.load(Ordering::Relaxed), 8);
    }

    #[test]
    fn dropping_the_pool_waits_for_queued_work() {
        let flag = Arc::new(AtomicU64::new(0));
        {
            let pool = ThreadPool::new(1);
            let worker_flag = Arc::clone(&flag);
            pool.execute(move || {
                std::thread::sleep(std::time::Duration::from_millis(5));
                worker_flag.store(1, Ordering::Release);
            });
        }
        assert_eq!(flag.load(Ordering::Acquire), 1);
    }

    #[test]
    fn dropping_the_last_pool_reference_on_a_worker_does_not_self_join() {
        // Regression (F1): the job holds the last `Arc<ThreadPool>`, so `Drop`
        // runs on the worker thread itself and must not join that thread.
        let pool = Arc::new(ThreadPool::new(1));
        let inner = Arc::clone(&pool);
        let (release, wait_for_release) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();

        pool.submit(move || {
            wait_for_release.recv().unwrap();
            drop(inner); // last reference: ThreadPool::drop runs here
            done.send(()).unwrap();
        });
        drop(pool);
        release.send(()).unwrap();
        finished
            .recv_timeout(std::time::Duration::from_secs(15))
            .expect("ThreadPool::drop self-joined its worker");
    }

    #[test]
    fn nested_parallel_for_finishes_all_items_before_panicking() {
        // Regression (F2): the inline fast path used to skip the remaining
        // items when one panicked.
        let pool = Arc::new(ThreadPool::new(2));
        let inner = Arc::clone(&pool);
        let ran = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&ran);
        let result = catch_unwind(AssertUnwindSafe(move || {
            pool.parallel_for(1, move |_| {
                let counter = Arc::clone(&counter);
                inner.parallel_for(10, move |i| {
                    counter.fetch_add(1, Ordering::Relaxed);
                    if i == 3 {
                        panic!("nested boom");
                    }
                });
            });
        }));
        assert!(result.is_err());
        assert_eq!(ran.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn worker_fast_path_finishes_all_items_before_panicking() {
        let pool = Arc::new(ThreadPool::new(1));
        let inner = Arc::clone(&pool);
        let ran = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&ran);
        let handle = pool.submit(move || {
            let counter = Arc::clone(&counter);
            inner.parallel_for(10, move |i| {
                counter.fetch_add(1, Ordering::Relaxed);
                if i == 3 {
                    panic!("worker boom");
                }
            });
        });
        let result = catch_unwind(AssertUnwindSafe(|| handle.wait()));
        assert!(result.is_err());
        assert_eq!(ran.load(Ordering::Relaxed), 10);
    }
}
