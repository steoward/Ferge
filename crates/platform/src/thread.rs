//! Worker pool, joinable jobs and parallel-for.
//!
//! The pool is a persistent set of worker threads fed by an unbounded queue.
//! `submit` returns a [`JobHandle`] that can be waited on, and `parallel_for`
//! splits an index range across the workers while the calling thread also
//! processes chunks (so a nested call can never deadlock the pool).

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
    _workers: Vec<std::thread::JoinHandle<()>>,
    sender: Sender<Job>,
    worker_count: usize,
}

struct JobDone {
    done: Mutex<bool>,
    ready: Condvar,
}

impl JobDone {
    fn complete(&self) {
        let mut done = self.done.lock();
        *done = true;
        self.ready.notify_all();
    }

    fn wait(&self) {
        let mut done = self.done.lock();
        while !*done {
            self.ready.wait(&mut done);
        }
    }
}

/// Completion handle returned by [`ThreadPool::submit`].
#[derive(Clone)]
pub struct JobHandle {
    done: Arc<JobDone>,
}

impl JobHandle {
    pub fn wait(&self) {
        self.done.wait();
    }

    pub fn is_done(&self) -> bool {
        *self.done.done.lock()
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
                        job()
                    }
                    Err(_) => break,
                }
            });
            workers.push(handle);
        }

        Self {
            _workers: workers,
            sender,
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

    pub fn execute<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.sender.send(Box::new(f)).unwrap();
    }

    /// Queues a job and returns a handle for waiting on it.
    pub fn submit<F>(&self, f: F) -> JobHandle
    where
        F: FnOnce() + Send + 'static,
    {
        let done = Arc::new(JobDone {
            done: Mutex::new(false),
            ready: Condvar::new(),
        });
        let signal = Arc::clone(&done);
        self.execute(move || {
            f();
            signal.complete();
        });
        JobHandle { done }
    }

    /// Runs `f(0..count)` across the pool and blocks until every index has
    /// been processed. The caller helps, so nested calls cannot deadlock.
    pub fn parallel_for<F>(&self, count: usize, f: F)
    where
        F: Fn(usize) + Send + Sync + 'static,
    {
        if count == 0 {
            return;
        }
        // Already inside a parallel region on this thread: run inline. This
        // keeps a nested call from waiting on work the saturated pool cannot
        // start.
        let Some(_scope) = ParallelScope::enter() else {
            for i in 0..count {
                f(i);
            }
            return;
        };
        let f = Arc::new(f);
        let next = Arc::new(AtomicUsize::new(0));
        let remaining = Arc::new((Mutex::new(self.worker_count), Condvar::new()));

        for _ in 0..self.worker_count {
            let f = Arc::clone(&f);
            let next = Arc::clone(&next);
            let remaining = Arc::clone(&remaining);
            self.execute(move || {
                let _scope = ParallelScope::enter();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    f(i);
                }
                let (left, finished) = &*remaining;
                let mut left = left.lock();
                *left -= 1;
                if *left == 0 {
                    finished.notify_all();
                }
            });
        }

        // The caller participates, which keeps the pool live even when every
        // worker is busy with another job.
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= count {
                break;
            }
            f(i);
        }

        let (left, finished) = &*remaining;
        let mut left = left.lock();
        while *left > 0 {
            finished.wait(&mut left);
        }
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        // Workers exit when the sender is dropped.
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
}
