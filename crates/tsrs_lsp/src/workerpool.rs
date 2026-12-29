// The threads that run asynchronous request work (Go: `go func() { doAsyncWork() }()` in dispatchLoop, a fresh
// goroutine per request). As in Go, a job never waits for a thread: when every worker is busy (often blocked on a
// checker, e.g. behind the one diagnostics checker), `go` starts another, so a request that needs no checker or a
// free one does not queue behind them. Up to `max(4, available_parallelism)` workers can wait for more jobs on
// this compiler graph; one started beyond that exits as soon as it finds no job, handing back its thread arena
// and slab (tsrs_core ptr `ReleaseAtExit`, arena `CurrentSlab`), so the number of threads follows the number of
// requests in flight, like Go's goroutines. Each has a 512 MB stack (the checker recurses as deeply as in the CLI;
// Go's goroutine stacks grow without a fixed limit); the reservation is virtual.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use tsrs_core::scoped::Workers;

pub(crate) const WORKER_STACK_SIZE: usize = 512 << 20;

type Job<'db> = Box<dyn FnOnce() + Send + 'db>;

struct WorkerPool<'db> {
    state: Mutex<WorkerPoolState<'db>>,
    cond: Condvar,
    // Workers that stay when there is no job.
    max_idle_threads: usize,
}

#[derive(Default)]
struct WorkerPoolState<'db> {
    closed: bool,
    jobs: VecDeque<Job<'db>>,
    threads: usize,
    idle: usize,
}

impl Default for WorkerPool<'_> {
    fn default() -> Self {
        let parallelism = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        Self { state: Mutex::default(), cond: Condvar::new(), max_idle_threads: parallelism.max(4) }
    }
}

fn get_pool() -> &'static WorkerPool<'static> {
    static POOL: OnceLock<WorkerPool<'static>> = OnceLock::new();
    POOL.get_or_init(WorkerPool::default)
}

// Go `go f()` for process-lifetime work.
pub fn go(f: impl FnOnce() + Send + 'static) {
    submit(get_pool(), f, |n| {
        std::thread::Builder::new()
            .name(format!("lsp-worker-{n}"))
            .stack_size(WORKER_STACK_SIZE)
            .spawn(|| worker_loop(get_pool()))
            .map(drop)
    });
}

/// Only the dispatcher submits requests. The workers own a reference to
/// the queue until they finish. Closing it wakes idle threads and drains
/// accepted jobs before the compiler's scoped threads join.
pub(crate) struct Requests<'db>(Arc<WorkerPool<'db>>);

impl<'db> Requests<'db> {
    pub(crate) fn new() -> Self {
        Self(Arc::default())
    }

    pub(crate) fn idle(&self) -> bool {
        let state = self.0.state.lock().unwrap();
        state.jobs.is_empty() && state.threads == state.idle
    }

    pub(crate) fn go(&self, workers: &Workers<'db>, f: impl FnOnce() + Send + 'db) {
        submit(&self.0, f, |_| {
            let pool = Arc::clone(&self.0);
            workers.spawn("lsp-request", move || worker_loop(&pool))
        });
    }
}

impl Drop for Requests<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().closed = true;
        self.0.cond.notify_all();
    }
}

fn submit<'db>(
    pool: &WorkerPool<'db>,
    f: impl FnOnce() + Send + 'db,
    launch: impl FnOnce(usize) -> std::io::Result<()>,
) {
    let mut state = pool.state.lock().unwrap();
    state.jobs.push_back(Box::new(f));
    // Each idle worker takes one queued job (a notified one still counts as idle until it wakes).
    if state.jobs.len() > state.idle {
        state.threads += 1;
        let n = state.threads;
        drop(state);
        let spawned = launch(n);
        if let Err(err) = spawned {
            // Out of threads or address space: the job waits for a running worker, as it did with a fixed pool.
            let mut state = pool.state.lock().unwrap();
            state.threads -= 1;
            assert!(state.threads > 0, "failed to spawn a language server worker thread: {err}");
        }
    } else {
        drop(state);
        pool.cond.notify_one();
    }
}

fn worker_loop(pool: &WorkerPool<'_>) {
    let mut state = pool.state.lock().unwrap();
    loop {
        if let Some(job) = state.jobs.pop_front() {
            drop(state);
            // Go's GOMAXPROCS: the thread starts at once, but runs once a slot is free (tsrs_core `runslots`).
            run_or_exit(|| tsrs_core::runslots::run(job));
            state = pool.state.lock().unwrap();
            continue;
        }
        if state.closed || state.threads > pool.max_idle_threads {
            state.threads -= 1;
            return;
        }
        state.idle += 1;
        state = pool.cond.wait(state).unwrap();
        state.idle -= 1;
    }
}

pub fn max_idle_threads() -> usize {
    get_pool().max_idle_threads
}

pub fn threads() -> usize {
    get_pool().state.lock().unwrap().threads
}

// An unrecovered panic in a goroutine ends a Go program (exit status 2, after the runtime prints the panic); the
// panic hook has already printed the message and location.
pub(crate) fn run_or_exit(f: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        std::process::exit(2);
    }
}
