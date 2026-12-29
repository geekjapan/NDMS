// SPDX-License-Identifier: AGPL-3.0-only
// Fork-join pool adapted from Nota's AudioThreadPool.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    any::Any,
    hint::spin_loop,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle, Thread},
    time::{Duration, Instant},
};

use crate::{ParallelRenderError, RenderError, workgroup};

const MAX_WORKERS: usize = 64;
// AudioThreadPool.cpp:291-351. Workers pause briefly after a job and keep
// waiting only between closely spaced jobs. Device callbacks are far apart.
const PAUSES: u32 = 64;
const CLOCK_PAUSES: u32 = 16;
const CLOSE_JOBS: Duration = Duration::from_micros(200);
const MAX_LINGER: Duration = Duration::from_micros(40);

/// The render threads that every graph of one engine or device output shares, as
/// EngineRuntime.h:813 keeps one pool. The first graph with tracks to spread
/// starts them. Drop the last clone on the control thread. It joins them.
#[derive(Clone, Default)]
pub struct RenderThreads(Arc<Reserved>);

#[derive(Default)]
struct Reserved {
    count: Option<usize>,
    pool: Mutex<Option<WorkerPool>>,
}

impl RenderThreads {
    /// None selects the machine default. Zero renders everything on the caller.
    pub fn new(count: Option<usize>) -> Self {
        Self(Arc::new(Reserved {
            count,
            pool: Mutex::default(),
        }))
    }

    pub fn count(&self) -> Option<usize> {
        self.0.count
    }

    pub(crate) fn pool(&self) -> Result<WorkerPool, RenderError> {
        let mut pool = self.0.pool.lock().unwrap();
        if pool.is_none() {
            *pool = Some(WorkerPool::new(self.0.count)?);
        }
        Ok(pool.clone().expect("started threads"))
    }

    /// CPU time that each started thread had used when it last went to sleep.
    pub fn cpu_seconds(&self) -> Vec<f64> {
        let pool = self.0.pool.lock().unwrap();
        pool.as_ref().map_or_else(Vec::new, WorkerPool::cpu_seconds)
    }
}

/// Threads that render independent tracks together with the audio callback.
/// Clones share the threads, which outlive every graph using them.
#[derive(Clone)]
pub(crate) struct WorkerPool(Arc<Threads>);

#[derive(Clone)]
pub(crate) struct PoolHealth(Arc<Shared>);

impl PoolHealth {
    /// Workers that stopped outside a render task, such as while joining the
    /// device workgroup. The caller renders their share.
    pub fn failed_workers(&self) -> u64 {
        self.0.failed.load(Ordering::Acquire)
    }
}

struct Threads {
    shared: Arc<Shared>,
    handles: Vec<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    // The generation of the current job, its task count and its next task.
    // A worker takes a task by advancing the whole word, so a delayed worker
    // cannot take one from a later job.
    tickets: AtomicU64,
    job: AtomicPtr<Job<'static>>,
    done: AtomicUsize,
    in_use: AtomicBool,
    last_end: AtomicU64,
    linger: AtomicU64,
    clock: OnceLock<Instant>,
    workers: Box<[Slot]>,
    stopped: AtomicBool,
    failed: AtomicU64,
    // Workers look at the device again when its number changes, so that none of
    // them takes the lock between tasks.
    device: Mutex<Option<workgroup::DeviceWorkgroup>>,
    binding: AtomicU32,
}

#[derive(Default)]
struct Slot {
    parked: AtomicBool,
    thread: OnceLock<Thread>,
    cpu: AtomicU64,
}

type Task<'a> = dyn Fn(usize, usize) + Sync + 'a;

struct Job<'a> {
    task: &'a Task<'a>,
    // Only a panicking task takes this lock.
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

const FIELD: u64 = 0xffff;

fn tickets(generation: u32, count: usize) -> u64 {
    (u64::from(generation) << 32) | ((count as u64) << 16)
}

fn unclaimed(word: u64) -> bool {
    word & FIELD < (word >> 16) & FIELD
}

impl WorkerPool {
    /// None selects the machine default. Zero renders everything on the caller.
    pub fn new(workers: Option<usize>) -> Result<Self, RenderError> {
        let count = workers
            .unwrap_or_else(crate::thread_clock::default_workers)
            .min(MAX_WORKERS);
        let shared = Arc::new(Shared {
            workers: (0..count).map(|_| Slot::default()).collect(),
            ..Shared::default()
        });
        shared.clock.get_or_init(Instant::now);
        let mut threads = Threads {
            shared,
            handles: Vec::with_capacity(count),
        };
        for index in 0..count {
            let shared = Arc::clone(&threads.shared);
            let handle = thread::Builder::new()
                .name(format!("ndms-render-{index}"))
                .spawn(move || {
                    let run = catch_unwind(AssertUnwindSafe(|| shared.work(index)));
                    if run.is_err() {
                        shared.failed.fetch_add(1, Ordering::Release);
                    }
                })
                .map_err(ParallelRenderError::Spawn)?;
            let slot = &threads.shared.workers[index];
            slot.thread.get_or_init(|| handle.thread().clone());
            threads.handles.push(handle);
        }
        Ok(Self(Arc::new(threads)))
    }

    /// Dedicated threads, excluding the caller.
    pub fn workers(&self) -> usize {
        self.0.shared.workers.len()
    }

    /// Readback that does not keep the threads running.
    pub(crate) fn health(&self) -> PoolHealth {
        PoolHealth(self.0.shared.clone())
    }

    /// Follow an output device in place of an earlier one.
    pub fn bind(&self, device: &workgroup::DeviceWorkgroup) {
        let shared = &self.0.shared;
        let mut bound = shared.device.lock().unwrap();
        if bound.as_ref().is_some_and(|bound| bound.is_same(device)) {
            return;
        }
        *bound = Some(device.clone());
        shared.binding.fetch_add(1, Ordering::Release);
        drop(bound);
        shared.wake_all();
    }

    fn cpu_seconds(&self) -> Vec<f64> {
        let workers = self.0.shared.workers.iter();
        workers
            .map(|worker| worker.cpu.load(Ordering::Relaxed) as f64 * 1e-9)
            .collect()
    }

    /// Call task(lane, index) once for every index below count and wait for all
    /// of them. The caller takes tasks too, as the lane after the last worker.
    /// Up to helpers parked workers are woken. With none, or while another
    /// caller uses the pool, every task runs here. Returns the time spent
    /// waiting for workers to finish.
    pub(crate) fn run(&self, count: usize, helpers: usize, task: &Task<'_>) -> Duration {
        let shared = &*self.0.shared;
        let caller = self.workers();
        let helpers = helpers.min(caller).min(count.saturating_sub(1));
        if helpers == 0 || count > FIELD as usize || shared.in_use.swap(true, Ordering::Acquire) {
            for index in 0..count {
                task(caller, index);
            }
            return Duration::ZERO;
        }
        let gap = shared
            .now()
            .saturating_sub(shared.last_end.load(Ordering::Relaxed));
        let linger = if gap < CLOSE_JOBS.as_nanos() as u64 {
            (2 * gap).min(MAX_LINGER.as_nanos() as u64)
        } else {
            0
        };
        shared.linger.store(linger, Ordering::Relaxed);
        let job = Job {
            task,
            panic: Mutex::new(None),
        };
        shared.done.store(0, Ordering::Relaxed);
        shared
            .job
            .store(ptr::from_ref(&job).cast_mut().cast(), Ordering::Release);
        let generation = (shared.tickets.load(Ordering::Relaxed) >> 32) as u32;
        // Pairs with park: either the worker sees this job or it is seen parked.
        shared
            .tickets
            .store(tickets(generation.wrapping_add(1), count), Ordering::SeqCst);
        shared
            .workers
            .iter()
            .filter(|worker| worker.parked.swap(false, Ordering::SeqCst))
            .take(helpers)
            .for_each(Slot::unpark);
        while shared.run_next(caller) {}
        // RenderGraphWaves waits for every task of a level, however late.
        // Returning earlier would leave a worker inside this stack frame.
        let idle = shared.now();
        while shared.done.load(Ordering::Acquire) < count {
            spin_loop();
        }
        let end = shared.now();
        shared.last_end.store(end, Ordering::Relaxed);
        shared.in_use.store(false, Ordering::Release);
        let panic = job.panic.into_inner();
        if let Some(payload) = panic.unwrap_or_else(|poisoned| poisoned.into_inner()) {
            resume_unwind(payload);
        }
        Duration::from_nanos(end - idle)
    }
}

impl Slot {
    fn unpark(&self) {
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }
}

impl Shared {
    fn now(&self) -> u64 {
        let start = self.clock.get().expect("started pool");
        start.elapsed().as_nanos() as u64
    }

    fn wake_all(&self) {
        self.workers.iter().for_each(Slot::unpark);
    }

    /// Take and run one task of the current job, if any is left.
    fn run_next(&self, lane: usize) -> bool {
        let mut word = self.tickets.load(Ordering::SeqCst);
        loop {
            if !unclaimed(word) {
                return false;
            }
            let job = self.job.load(Ordering::Acquire);
            match self.tickets.compare_exchange_weak(
                word,
                word + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    let index = (word & FIELD) as usize;
                    // SAFETY: the unchanged word proves that this job still had
                    // unfinished tasks when its pointer was read. The caller
                    // keeps it alive until done counts this task.
                    let job = unsafe { &*job };
                    let run = catch_unwind(AssertUnwindSafe(|| (job.task)(lane, index)));
                    if let Err(payload) = run {
                        *job.panic.lock().unwrap() = Some(payload);
                    }
                    self.done.fetch_add(1, Ordering::Release);
                    return true;
                }
                Err(current) => word = current,
            }
        }
    }

    fn work(&self, index: usize) {
        while !self.stopped.load(Ordering::Acquire) {
            let binding = self.binding.load(Ordering::Acquire);
            let device = self.device.lock().unwrap().clone();
            if let Some(device) = &device {
                device.wake_on_change(thread::current());
            }
            self.serve(index, device.as_ref(), binding);
        }
    }

    /// Take tasks for as long as the pool follows this device.
    fn serve(&self, index: usize, device: Option<&workgroup::DeviceWorkgroup>, binding: u32) {
        let slot = &self.workers[index];
        let mut group = workgroup::Worker::default();
        while !self.stopped.load(Ordering::Acquire)
            && self.binding.load(Ordering::Acquire) == binding
        {
            if let Some(device) = device {
                group.follow(device);
            }
            let mut pauses = 0;
            let mut idle = None;
            loop {
                if self.run_next(index) {
                    pauses = 0;
                    idle = None;
                    continue;
                }
                if pauses >= PAUSES && pauses.is_multiple_of(CLOCK_PAUSES) {
                    let since = *idle.get_or_insert_with(|| self.now());
                    if self.now() - since >= self.linger.load(Ordering::Relaxed) {
                        break;
                    }
                }
                pauses += 1;
                spin_loop();
            }
            if let Some(used) = crate::thread_cpu_nanos() {
                slot.cpu.store(used, Ordering::Relaxed);
            }
            // Pairs with run: publish parked before the last look at the job.
            slot.parked.store(true, Ordering::SeqCst);
            if !unclaimed(self.tickets.load(Ordering::SeqCst))
                && !self.stopped.load(Ordering::SeqCst)
            {
                thread::park();
            }
            slot.parked.store(false, Ordering::SeqCst);
        }
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        self.shared.wake_all();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, atomic::AtomicU32};

    #[test]
    fn every_task_runs_once_whatever_the_helper_count() {
        for workers in [0, 1, 3] {
            let pool = WorkerPool::new(Some(workers)).unwrap();
            assert_eq!(pool.workers(), workers);
            for round in 0..2000 {
                let count = round % 9;
                let runs: [AtomicU32; 9] = Default::default();
                pool.run(count, round % 5, &|lane, index| {
                    assert!(lane <= workers);
                    runs[index].fetch_add(1, Ordering::Relaxed);
                });
                for (index, runs) in runs.iter().enumerate() {
                    assert_eq!(runs.load(Ordering::Relaxed), u32::from(index < count));
                }
            }
            assert_eq!(pool.health().failed_workers(), 0);
        }
    }

    // AudioThreadPool.h:192-196: the caller waits for a taken task and never
    // substitutes another result.
    #[test]
    fn the_caller_waits_for_a_late_worker() {
        let pool = WorkerPool::new(Some(1)).unwrap();
        let both = Barrier::new(2);
        let results: [AtomicU32; 2] = Default::default();
        pool.run(2, 1, &|lane, index| {
            both.wait();
            if lane == 0 {
                thread::sleep(Duration::from_millis(30));
            }
            results[index].store(1 + lane as u32, Ordering::Relaxed);
        });
        let mut lanes = results.map(|lane| lane.into_inner());
        lanes.sort_unstable();
        assert_eq!(lanes, [1, 2]);
    }

    #[test]
    fn a_failed_task_reaches_the_caller_after_the_others_finish() {
        let pool = WorkerPool::new(Some(2)).unwrap();
        for failing in 0..8 {
            let finished = AtomicU32::new(0);
            let run = catch_unwind(AssertUnwindSafe(|| {
                pool.run(8, 2, &|_, index| {
                    assert_ne!(index, failing, "injected task failure");
                    finished.fetch_add(1, Ordering::Relaxed);
                });
            }));
            assert!(run.is_err());
            assert_eq!(finished.load(Ordering::Relaxed), 7);
        }
        let ran = AtomicU32::new(0);
        pool.run(8, 2, &|_, _| {
            ran.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(ran.into_inner(), 8);
        assert_eq!(pool.health().failed_workers(), 0);
    }

    #[test]
    fn a_second_caller_renders_alone_while_the_pool_is_busy() {
        let pool = WorkerPool::new(Some(1)).unwrap();
        let outer = AtomicU32::new(0);
        let inner = AtomicU32::new(0);
        pool.run(2, 1, &|_, _| {
            outer.fetch_add(1, Ordering::Relaxed);
            pool.clone().run(3, 1, &|lane, _| {
                assert_eq!(lane, 1);
                inner.fetch_add(1, Ordering::Relaxed);
            });
        });
        assert_eq!((outer.into_inner(), inner.into_inner()), (2, 6));
    }

    #[test]
    fn parked_workers_join_and_leave_each_bound_device() {
        let pool = WorkerPool::new(Some(2)).unwrap();
        let device = workgroup::DeviceWorkgroup::default();
        pool.bind(&device);
        let members = Arc::new(AtomicU32::new(0));
        let joined = members.clone();
        let session = device
            .start(move || {
                joined.fetch_add(1, Ordering::Relaxed);
                let left = joined.clone();
                Some(Box::new(move || {
                    left.fetch_sub(1, Ordering::Relaxed);
                }))
            })
            .unwrap();
        let limit = Instant::now() + Duration::from_secs(5);
        while members.load(Ordering::Relaxed) < 2 {
            assert!(Instant::now() < limit);
            thread::yield_now();
        }
        // The next stream of the same engine keeps these threads.
        let next = workgroup::DeviceWorkgroup::default();
        pool.bind(&next);
        let moved = Arc::new(AtomicU32::new(0));
        let joined = moved.clone();
        let following = next
            .start(move || {
                joined.fetch_add(1, Ordering::Relaxed);
                let left = joined.clone();
                Some(Box::new(move || {
                    left.fetch_sub(1, Ordering::Relaxed);
                }))
            })
            .unwrap();
        while moved.load(Ordering::Relaxed) < 2 || members.load(Ordering::Relaxed) > 0 {
            assert!(Instant::now() < limit);
            thread::yield_now();
        }
        drop(session);
        assert_eq!(moved.load(Ordering::Relaxed), 2);
        drop(following);
        assert_eq!(moved.load(Ordering::Relaxed), 0);
        let ran = AtomicU32::new(0);
        pool.run(4, 2, &|_, _| {
            ran.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(ran.into_inner(), 4);
    }
}
