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
//! and `parallel_for` finishes all items before re-raising the lowest-index
//! panic in its caller.

use std::any::Any;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crossbeam::channel::{unbounded, Sender};
use parking_lot::{Condvar, Mutex};

type Job = Box<dyn FnOnce() + Send + 'static>;

/// The pool's job queue. Shared with workers and with waiters that help run
/// queued work while they block.
type SharedQueue = Arc<Mutex<crossbeam::channel::Receiver<Job>>>;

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
    queue: SharedQueue,
    worker_count: usize,
}

/// Job state shared with a [`JobHandle`].
///
/// `panic` is the original payload, delivered to the first waiter. The
/// message is kept so every later waiter can re-raise an equivalent panic
/// instead of silently observing success.
struct JobState {
    completed: bool,
    panic: Option<Box<dyn Any + Send>>,
    panic_message: Option<String>,
}

struct JobDone {
    state: Mutex<JobState>,
    ready: Condvar,
    /// The queue this job belongs to, if any. `wait` helps run queued jobs so
    /// that a waiter cannot be the only thread able to make progress.
    queue: Option<SharedQueue>,
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "job panicked".to_string()
    }
}

impl JobDone {
    fn complete(&self, panic: Option<Box<dyn Any + Send>>) {
        let message = panic.as_deref().map(panic_message);
        let mut state = self.state.lock();
        state.completed = true;
        state.panic = panic;
        state.panic_message = message;
        self.ready.notify_all();
    }

    fn wait(&self) {
        loop {
            // Help one queued job when no idle worker holds the queue lock:
            // if every worker is busy (or blocked waiting on us), the waiter
            // may be the only thread able to run the job it needs.
            if let Some(queue) = &self.queue {
                if let Some(receiver) = queue.try_lock() {
                    match receiver.try_recv() {
                        Ok(job) => {
                            drop(receiver);
                            let _worker = WorkerScope::enter();
                            let _ = catch_unwind(AssertUnwindSafe(job));
                            continue;
                        }
                        Err(crossbeam::channel::TryRecvError::Empty)
                        | Err(crossbeam::channel::TryRecvError::Disconnected) => {}
                    }
                }
            }

            let mut state = self.state.lock();
            if state.completed {
                if let Some(payload) = state.panic.take() {
                    drop(state);
                    resume_unwind(payload);
                }
                if let Some(message) = state.panic_message.clone() {
                    drop(state);
                    resume_unwind(Box::new(message));
                }
                return;
            }
            // Bounded wait so a job queued after the last check is still
            // noticed even if no worker is around to run it.
            self.ready
                .wait_for(&mut state, std::time::Duration::from_millis(1));
        }
    }

    fn is_done(&self) -> bool {
        self.state.lock().completed
    }
}

/// Completion handle returned by [`ThreadPool::submit`].
///
/// [`JobHandle::wait`] re-raises a panic from the job in every caller: the
/// first waiter gets the original payload, later waiters get an equivalent
/// panic carrying the retained message.
#[derive(Clone)]
pub struct JobHandle {
    done: Arc<JobDone>,
}

impl JobHandle {
    /// Blocks until the job has finished, re-raising its panic in this thread.
    ///
    /// While waiting, this call helps run jobs queued to the handle's pool, so
    /// a waiter cannot be the only thread able to make progress. Every waiter
    /// observes a panic: the first gets the original payload, later ones get
    /// the retained message. A wait cycle where each running job waits for the
    /// other can still deadlock (there is no job left to help with), so avoid
    /// such cycles. Waiting is safe from workers, spawned threads and other
    /// pools.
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
    /// Lowest panicking item index and its payload, so the delivered panic is
    /// deterministic instead of whichever thread locked first.
    panic: Mutex<Option<(usize, Box<dyn Any + Send>)>>,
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

    fn record_panic(&self, index: usize, payload: Box<dyn Any + Send>) {
        let mut panic = self.panic.lock();
        let replace = match panic.as_ref() {
            Some((current, _)) => index < *current,
            None => true,
        };
        if replace {
            *panic = Some((index, payload));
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
        self.panic.lock().take().map(|(_, payload)| payload)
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
        completion.record_panic(index, payload);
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
            queue: Arc::clone(&receiver),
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
                panic_message: None,
            }),
            ready: Condvar::new(),
            queue: Some(Arc::clone(&self.queue)),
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
    /// exactly once and the lowest-index panic is re-raised in the caller
    /// afterwards (deterministic even when several items panic).
    pub fn parallel_for<F>(&self, count: usize, f: F)
    where
        F: Fn(usize) + Send + Sync + 'static,
    {
        if count == 0 {
            return;
        }
        // Fast path: already inside a parallel region or on a pool worker, run
        // inline instead of queueing recursive helpers. It keeps the same
        // contract as the parallel path: every item runs, then the lowest-index
        // panic is re-raised.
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
        // Closing the queue lets workers drain the remaining jobs and exit.
        self.sender.take();
        let current = std::thread::current().id();
        // A job (or a waiter helping one) may drop the last reference while
        // running on a pool thread. Joining peers then risks a cycle: a peer
        // job can be waiting for the dropping job to return. Detach every
        // worker in that case; the closed queue still makes them drain and
        // exit, but `drop` no longer promises that peers have finished.
        //
        // Caveat: the detach above recognises the worker thread itself. If the
        // last reference is dropped from some *other* thread that a worker is
        // joined by (a Wait-like join cycle across threads), `join` can still
        // deadlock. The drain-before-return guarantee therefore holds only
        // when no such join cycle exists; do not rely on it from an arbitrary
        // thread that a worker might be waiting for.
        let on_worker = IS_POOL_WORKER.with(|flag| flag.get())
            || self.workers.iter().any(|(id, _)| *id == current);
        for (_, worker) in self.workers.drain(..) {
            if on_worker {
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
    fn dropping_the_last_pool_reference_on_a_worker_does_not_join_peers() {
        // Regression (TP-1): the dropping worker must detach every worker,
        // because a peer job may be waiting for the dropping job to return.
        let pool = Arc::new(ThreadPool::new(2));
        let inner = Arc::clone(&pool);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let peer_started = Arc::new((Mutex::new(false), Condvar::new()));
        let (sender, receiver) = std::sync::mpsc::channel();

        let peer_gate = Arc::clone(&gate);
        let peer_started_flag = Arc::clone(&peer_started);
        let peer_sender = sender.clone();
        pool.submit(move || {
            *peer_started_flag.0.lock() = true;
            peer_started_flag.1.notify_all();
            let (lock, ready) = &*peer_gate;
            let mut open = lock.lock();
            while !*open {
                ready.wait(&mut open);
            }
            peer_sender.send("peer").unwrap();
        });

        // Wait until the peer occupies the other worker.
        {
            let (lock, ready) = &*peer_started;
            let mut started = lock.lock();
            while !*started {
                ready.wait(&mut started);
            }
        }

        let dropper_sender = sender.clone();
        pool.submit(move || {
            drop(inner); // last Arc once the main thread drops its own
            // Post-drop code must run even though the peer is blocked.
            *gate.0.lock() = true;
            gate.1.notify_all();
            dropper_sender.send("dropper").unwrap();
        });
        drop(pool);

        let mut finished = Vec::new();
        for _ in 0..2 {
            finished.push(
                receiver
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("a job never finished: drop joined a peer"),
            );
        }
        finished.sort();
        assert_eq!(finished, ["dropper", "peer"]);
    }

    #[test]
    fn spawned_thread_can_submit_and_wait_on_the_same_pool() {
        // Regression (TP-2): the spawned thread is not a pool worker, so the
        // old pure-condvar wait could never run the job it waited for.
        let pool = Arc::new(ThreadPool::new(1));
        let inner = Arc::clone(&pool);
        let handle = pool.submit(move || {
            std::thread::spawn(move || {
                inner.submit(|| {}).wait();
            })
            .join()
            .unwrap();
        });
        with_watchdog("spawned submit+wait", move || handle.wait());
    }

    #[test]
    fn worker_can_submit_and_wait_on_the_same_pool() {
        let pool = Arc::new(ThreadPool::new(1));
        let inner = Arc::clone(&pool);
        let handle = pool.submit(move || {
            inner.submit(|| {}).wait();
        });
        with_watchdog("worker submit+wait", move || handle.wait());
    }

    #[test]
    fn waiting_helps_another_pools_queue() {
        let pool_a = Arc::new(ThreadPool::new(1));
        let pool_b = Arc::new(ThreadPool::new(1));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));

        let blocker_gate = Arc::clone(&gate);
        let blocker = pool_b.submit(move || {
            let (lock, ready) = &*blocker_gate;
            let mut open = lock.lock();
            while !*open {
                ready.wait(&mut open);
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(20));

        let pool_b_inner = Arc::clone(&pool_b);
        let outer = pool_a.submit(move || {
            // B's only worker is blocked, so the waiter must run this itself.
            pool_b_inner.submit(|| {}).wait();
        });

        with_watchdog("cross-pool wait", move || {
            outer.wait();
            let (lock, ready) = &*gate;
            *lock.lock() = true;
            ready.notify_all();
            blocker.wait();
        });
    }

    #[test]
    fn every_waiter_observes_a_job_panic() {
        // Regression (TP-3): later waiters used to return normally.
        let pool = ThreadPool::new(1);
        let handle = pool.submit(|| panic!("job boom"));
        for waiter in 0..3 {
            let result = catch_unwind(AssertUnwindSafe(|| handle.wait()));
            assert!(result.is_err(), "waiter {waiter} missed the panic");
        }
    }

    #[test]
    fn concurrent_waiters_all_observe_a_job_panic() {
        let pool = ThreadPool::new(1);
        let handle = pool.submit(|| panic!("concurrent boom"));
        let observed = Arc::new(AtomicU64::new(0));
        let waiters: Vec<_> = (0..8)
            .map(|_| {
                let handle = handle.clone();
                let observed = Arc::clone(&observed);
                std::thread::spawn(move || {
                    if catch_unwind(AssertUnwindSafe(|| handle.wait())).is_err() {
                        observed.fetch_add(1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        for waiter in waiters {
            waiter.join().unwrap();
        }
        assert_eq!(observed.load(Ordering::Relaxed), 8);
    }

    #[test]
    fn parallel_for_delivers_the_lowest_panicking_item() {
        // Regression (TP-4): item 0 panics late, so temporal order used to
        // deliver a different item's panic.
        let pool = ThreadPool::new(4);
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.parallel_for(8, |i| {
                if i == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
                panic!("item {i}");
            });
        }));
        let payload = result.expect_err("a panic must be re-raised");
        let message = payload
            .downcast_ref::<&str>()
            .map(|message| message.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        assert_eq!(message, "item 0");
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

    // ------------------------------------------------------------------
    // Bounded deterministic whole-system stress
    // ------------------------------------------------------------------

    type QueueWeak = std::sync::Weak<Mutex<crossbeam::channel::Receiver<Job>>>;

    /// xorshift64* - dependency-free deterministic randomness for the stress.
    struct StressRng(u64);

    impl StressRng {
        fn new(seed: u64) -> Self {
            Self(seed | 1)
        }

        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn chance(&mut self, one_in: usize) -> bool {
            self.below(one_in) == 0
        }
    }

    fn assert_each_once(slots: &[AtomicU64], label: &str) {
        for (index, slot) in slots.iter().enumerate() {
            assert_eq!(
                slot.load(Ordering::Acquire),
                1,
                "{label}: item {index} did not run exactly once"
            );
        }
    }

    fn delivered_panic(result: &std::thread::Result<()>) -> Option<String> {
        result
            .as_ref()
            .err()
            .map(|payload| panic_message(&**payload))
    }

    /// Waits until every worker released its queue reference. Each worker holds
    /// one for its whole life, so this proves the OS threads exited after drop.
    fn wait_for_worker_exit(queue: &QueueWeak) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while queue.upgrade().is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "worker threads leaked after the pool was dropped"
            );
            std::thread::yield_now();
        }
    }

    /// Plain `parallel_for` with zero to a few panicking items: every index runs
    /// exactly once and the lowest panicking index is the delivered panic.
    fn stress_plain_parallel_for(pool: &ThreadPool, rng: &mut StressRng, log: &mut Vec<String>) {
        let count = 1 + rng.below(24);
        let panics: Vec<usize> = (0..count).filter(|_| rng.chance(8)).collect();
        let hits: Arc<Vec<AtomicU64>> =
            Arc::new((0..count).map(|_| AtomicU64::new(0)).collect());
        let closure_hits = Arc::clone(&hits);
        let closure_panics = panics.clone();
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.parallel_for(count, move |i| {
                closure_hits[i].fetch_add(1, Ordering::AcqRel);
                if closure_panics.contains(&i) {
                    panic!("item {i}");
                }
            });
        }));
        assert_each_once(&hits, "plain");
        let expected = panics.iter().min().map(|i| format!("item {i}"));
        assert_eq!(
            delivered_panic(&result),
            expected,
            "plain: wrong panic delivered"
        );
        log.push(format!("plain count={count} panics={panics:?}"));
    }

    /// Nested `parallel_for`: outer items run inner calls which panic on one
    /// index. Every (outer, inner) pair must run exactly once before the outer
    /// lowest panic is re-raised.
    fn stress_nested_parallel_for(
        pool: &Arc<ThreadPool>,
        rng: &mut StressRng,
        log: &mut Vec<String>,
    ) {
        let outer = 1 + rng.below(5);
        let inner = 1 + rng.below(8);
        let panic_at = rng.chance(3).then(|| rng.below(inner));
        let hits: Arc<Vec<AtomicU64>> =
            Arc::new((0..outer * inner).map(|_| AtomicU64::new(0)).collect());
        let pool_for_outer = Arc::clone(pool);
        let hits_for_outer = Arc::clone(&hits);
        let result = catch_unwind(AssertUnwindSafe(move || {
            let pool_for_inner_outer = Arc::clone(&pool_for_outer);
            pool_for_outer.parallel_for(outer, move |o| {
                let pool_for_inner = Arc::clone(&pool_for_inner_outer);
                let hits_for_inner = Arc::clone(&hits_for_outer);
                pool_for_inner.parallel_for(inner, move |i| {
                    hits_for_inner[o * inner + i].fetch_add(1, Ordering::AcqRel);
                    if panic_at == Some(i) {
                        panic!("inner item {i}");
                    }
                });
            });
        }));
        assert_each_once(&hits, "nested");
        let expected = panic_at.map(|i| format!("inner item {i}"));
        assert_eq!(
            delivered_panic(&result),
            expected,
            "nested: wrong panic delivered"
        );
        log.push(format!(
            "nested outer={outer} inner={inner} panic_at={panic_at:?}"
        ));
    }

    /// `parallel_for` from a thread spawned by a worker while the pool may be
    /// saturated: the spawned thread must finish every item without help.
    fn stress_worker_spawned_parallel_for(
        pool: &Arc<ThreadPool>,
        rng: &mut StressRng,
        log: &mut Vec<String>,
    ) {
        let count = 1 + rng.below(10);
        let panic_at = rng.chance(3).then(|| rng.below(count));
        let hits: Arc<Vec<AtomicU64>> =
            Arc::new((0..count).map(|_| AtomicU64::new(0)).collect());
        let pool_for_spawn = Arc::clone(pool);
        let hits_for_spawn = Arc::clone(&hits);
        let handle = pool.submit(move || {
            std::thread::spawn(move || {
                pool_for_spawn.parallel_for(count, move |i| {
                    hits_for_spawn[i].fetch_add(1, Ordering::AcqRel);
                    if panic_at == Some(i) {
                        panic!("spawned item {i}");
                    }
                });
            })
            .join()
            .unwrap();
        });
        let result = catch_unwind(AssertUnwindSafe(|| handle.wait()));
        assert_each_once(&hits, "spawned");
        assert_eq!(
            result.is_err(),
            panic_at.is_some(),
            "spawned: unexpected panic outcome"
        );
        log.push(format!(
            "spawned count={count} panic_at={panic_at:?} panicked={}",
            result.is_err()
        ));
    }

    /// A job that submits to the same pool and waits, directly or from a
    /// worker-spawned thread; a panic must cross both waits.
    fn stress_submit_and_wait(pool: &Arc<ThreadPool>, rng: &mut StressRng, log: &mut Vec<String>) {
        let panics = rng.chance(4);
        let via_spawn = rng.chance(2);
        let inner = Arc::clone(pool);
        let handle = pool.submit(move || {
            let nested = move || {
                if panics {
                    panic!("nested job boom");
                }
            };
            if via_spawn {
                let inner = Arc::clone(&inner);
                std::thread::spawn(move || inner.submit(nested).wait())
                    .join()
                    .unwrap();
            } else {
                inner.submit(nested).wait();
            }
        });
        let result = catch_unwind(AssertUnwindSafe(|| handle.wait()));
        assert_eq!(result.is_err(), panics, "submit+wait lost a panic");
        log.push(format!(
            "submit-wait spawn={via_spawn} panicked={}",
            result.is_err()
        ));
    }

    /// Several threads wait on one panicking job at the same time; every one of
    /// them must observe the panic, not just the first.
    fn stress_multi_waiter_panic(pool: &ThreadPool, rng: &mut StressRng, log: &mut Vec<String>) {
        let waiters = 2 + rng.below(4);
        let handle = pool.submit(|| panic!("shared boom"));
        let observed = Arc::new(AtomicU64::new(0));
        let barrier = Arc::new(std::sync::Barrier::new(waiters));
        let threads: Vec<_> = (0..waiters)
            .map(|_| {
                let handle = handle.clone();
                let observed = Arc::clone(&observed);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    if catch_unwind(AssertUnwindSafe(|| handle.wait())).is_err() {
                        observed.fetch_add(1, Ordering::AcqRel);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(
            observed.load(Ordering::Acquire),
            waiters as u64,
            "a waiter missed the panic"
        );
        log.push(format!("multi-waiter waiters={waiters}"));
    }

    /// A wait on pool B from a job running on pool A while B's only worker is
    /// blocked: the waiter must run B's queued job itself.
    fn stress_cross_pool_wait(
        pool_a: &Arc<ThreadPool>,
        pool_b: &Arc<ThreadPool>,
        log: &mut Vec<String>,
    ) {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let started = Arc::new((Mutex::new(false), Condvar::new()));

        let blocker_gate = Arc::clone(&gate);
        let blocker_started = Arc::clone(&started);
        let blocker = pool_b.submit(move || {
            *blocker_started.0.lock() = true;
            blocker_started.1.notify_all();
            let (lock, ready) = &*blocker_gate;
            let mut open = lock.lock();
            while !*open {
                ready.wait(&mut open);
            }
        });

        // Wait until B's worker is really occupied - no sleeps.
        {
            let (lock, ready) = &*started;
            let mut flag = lock.lock();
            while !*flag {
                ready.wait(&mut flag);
            }
        }

        let pool_b_inner = Arc::clone(pool_b);
        let outer = pool_a.submit(move || {
            pool_b_inner.submit(|| {}).wait();
        });
        outer.wait();

        let (lock, ready) = &*gate;
        *lock.lock() = true;
        ready.notify_all();
        blocker.wait();
        log.push("cross-pool".to_string());
    }

    /// Drops a pool while jobs are still queued and running, from the driver
    /// or from a foreign thread: the drop drains them, every handle still
    /// completes (and keeps its panic), and no worker thread survives.
    fn stress_drop_racing(rng: &mut StressRng, log: &mut Vec<String>) {
        let workers = 1 + rng.below(4);
        let jobs = 4 + rng.below(8);
        let via_spawn = rng.chance(2);
        let mut panicking = Vec::new();
        let ran = Arc::new(AtomicU64::new(0));
        let pool = Arc::new(ThreadPool::new(workers));
        let queue = Arc::downgrade(&pool.queue);
        let mut handles = Vec::new();
        for job in 0..jobs {
            let panics = rng.chance(4);
            if panics {
                panicking.push(job);
            }
            let ran = Arc::clone(&ran);
            handles.push(pool.submit(move || {
                ran.fetch_add(1, Ordering::AcqRel);
                std::thread::yield_now();
                if panics {
                    panic!("drop-race job {job}");
                }
            }));
        }
        if via_spawn {
            std::thread::spawn(move || drop(pool)).join().unwrap();
        } else {
            drop(pool);
        }
        assert_eq!(
            ran.load(Ordering::Acquire),
            jobs as u64,
            "drop returned before every queued job ran"
        );
        let mut observed = 0;
        for handle in handles {
            if catch_unwind(AssertUnwindSafe(|| handle.wait())).is_err() {
                observed += 1;
            }
        }
        assert_eq!(
            observed,
            panicking.len(),
            "a waiter missed a drop-race panic"
        );
        wait_for_worker_exit(&queue);
        log.push(format!(
            "drop-race workers={workers} jobs={jobs} via_spawn={via_spawn} panicking={panicking:?}"
        ));
    }

    /// The last `Arc<ThreadPool>` is dropped by a job on a worker while peer
    /// jobs are still outstanding: workers detach, drain and exit, and every
    /// handle completes.
    fn stress_self_drop_racing(rng: &mut StressRng, log: &mut Vec<String>) {
        let workers = 2 + rng.below(3);
        let jobs = 4 + rng.below(6);
        let pool = Arc::new(ThreadPool::new(workers));
        let queue = Arc::downgrade(&pool.queue);
        let ran = Arc::new(AtomicU64::new(0));
        let mut handles = Vec::new();

        let dropping = Arc::clone(&pool);
        let ran_in_dropper = Arc::clone(&ran);
        handles.push(pool.submit(move || {
            drop(dropping);
            ran_in_dropper.fetch_add(1, Ordering::AcqRel);
        }));
        for _ in 1..jobs {
            let ran = Arc::clone(&ran);
            handles.push(pool.submit(move || {
                ran.fetch_add(1, Ordering::AcqRel);
            }));
        }
        drop(pool);
        for handle in handles {
            let _ = catch_unwind(AssertUnwindSafe(|| handle.wait()));
        }
        assert_eq!(ran.load(Ordering::Acquire), jobs as u64);
        wait_for_worker_exit(&queue);
        log.push(format!("self-drop workers={workers} jobs={jobs}"));
    }

    /// Runs a bounded seeded workload and returns its completion log. Two runs
    /// with the same seed must produce the same log: every event it records is
    /// one the API promises deterministically (exactly-once items, lowest
    /// panic, every waiter sees it).
    fn run_thread_pool_stress(seed: u64) -> Vec<String> {
        let mut rng = StressRng::new(seed);
        let mut log = Vec::new();
        let pool = Arc::new(ThreadPool::new(1 + rng.below(4)));
        let other = Arc::new(ThreadPool::new(1 + rng.below(4)));
        log.push(format!(
            "seed={seed} pools={},{}",
            pool.worker_count(),
            other.worker_count()
        ));

        for round in 0..32 {
            match rng.below(6) {
                0 => stress_plain_parallel_for(&pool, &mut rng, &mut log),
                1 => stress_nested_parallel_for(&pool, &mut rng, &mut log),
                2 => stress_worker_spawned_parallel_for(&pool, &mut rng, &mut log),
                3 => stress_submit_and_wait(&pool, &mut rng, &mut log),
                4 => stress_multi_waiter_panic(&pool, &mut rng, &mut log),
                _ => stress_cross_pool_wait(&pool, &other, &mut log),
            }
            log.push(format!("round {round} done"));
        }

        // Helper jobs from early-returning `parallel_for` calls may still be
        // queued: dropping must drain them and exit every worker.
        let pool_queue = Arc::downgrade(&pool.queue);
        let other_queue = Arc::downgrade(&other.queue);
        drop(pool);
        drop(other);
        wait_for_worker_exit(&pool_queue);
        wait_for_worker_exit(&other_queue);

        stress_drop_racing(&mut rng, &mut log);
        stress_self_drop_racing(&mut rng, &mut log);
        log
    }

    #[test]
    fn deterministic_stress_across_nested_calls_panics_waits_and_drops() {
        with_watchdog("thread pool stress", || {
            let seed = 0xC0FFEE_u64;
            let first = run_thread_pool_stress(seed);
            let second = run_thread_pool_stress(seed);
            assert_eq!(
                first, second,
                "the same seed must reproduce the same completion log"
            );
            assert!(first.len() > 24, "stress log unexpectedly short");
        });
    }
}
