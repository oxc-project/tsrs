//! Scoped workers for background disposal of replaced programs and signature jobs.
//! File records borrow the watch session graph, independently of these jobs.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

/// One set of watch programs. Keep unchanged trees for normal edits,
/// then carry only incremental history across a storage replacement.
#[derive(Clone)]
pub struct Budget {
    capacity: tsrs_core::arena::GraphCapacity,
    limit: usize,
}

impl Budget {
    pub(super) fn start(&mut self) {
        // Keep the normal incremental path for small edits. On large
        // projects cap the extra space reserved for old versions. A
        // single build can cross this limit by any amount.
        let initial = self.capacity.bytes();
        self.limit = initial.saturating_add((initial / 2).clamp(8 << 20, 512 << 20));
    }

    pub(super) fn report_replacement(&self, wm: &crate::watchmanager::WatchManager) {
        wm.debug(|| {
            format!(
                "[watch] replacing program storage ({} bytes reserved, limit {})\n",
                self.capacity.bytes(),
                self.limit
            )
        });
    }

    pub(super) fn full(&self) -> bool {
        self.capacity.bytes() >= self.limit
    }
}

/// A replacement starts only after the previous generation's workers
/// have joined and its graph borrows have all ended.
pub fn with_graph<R>(
    libraries: &tsrs_compiler::WatchLibraries,
    run: impl for<'db> FnOnce(tsrs_compiler::ProgramDb<'db>, Budget) -> R,
) -> R {
    let capacity = tsrs_core::arena::GraphCapacity::default();
    let mut config = tsrs_compiler::ConfigStorage::new();
    config.files = tsrs_ast::FileStorage::independent(65_536, "file");
    config.count_chunks(&capacity);
    let mut program = tsrs_compiler::ProgramStorage::new(&config);
    program.count_chunks(&capacity);
    program.watch_libraries.clone_from(libraries);
    run(&program, Budget { capacity, limit: usize::MAX })
}

type FreeJob<'db> = Box<dyn FnOnce() + Send + 'db>;
type Worker<'db> = mpsc::Sender<Option<FreeJob<'db>>>;

struct StopWorkers<'db>(Vec<Worker<'db>>);
impl Drop for StopWorkers<'_> {
    fn drop(&mut self) {
        for tx in &self.0 {
            let _ = tx.send(None);
        }
    }
}

pub struct Freer<'db> {
    free: Option<Worker<'db>>,
    signatures: Option<Worker<'db>>,
    bounded_pending: Arc<AtomicUsize>,
}

impl<'db> Freer<'db> {
    pub(crate) fn inline() -> Self {
        Self { free: None, signatures: None, bounded_pending: Arc::default() }
    }

    // Workers only see borrows from the enclosing build. End both queues
    // before joining, even if a cancelled job holds a sender.
    pub(crate) fn with_workers<R>(in_place: bool, watch: bool, f: impl FnOnce(Self) -> R) -> R {
        if in_place || tsrs_core::NO_THREADS {
            return f(Self::inline());
        }
        std::thread::scope(|scope| {
            let mut guard = StopWorkers(Vec::new());
            let mut launch = |name: &str| {
                let (tx, rx) = mpsc::channel::<Option<FreeJob<'db>>>();
                std::thread::Builder::new()
                    .name(name.to_string())
                    .spawn_scoped(scope, move || {
                        while let Ok(Some(job)) = rx.recv() {
                            job();
                        }
                    })
                    .expect("failed to start a build worker");
                guard.0.push(tx.clone());
                tx
            };
            let free = Some(launch("tsrs-free-program"));
            let signatures = watch.then(|| launch("tsrs-signatures"));
            f(Self { free, signatures, bounded_pending: Arc::default() })
        })
    }

    pub(crate) fn signatures(&self, job: impl FnOnce() + Send + 'db) -> mpsc::Receiver<()> {
        let (done, rx) = mpsc::channel();
        let run = move || {
            job();
            let _ = done.send(());
        };
        if let Some(tx) = &self.signatures {
            tx.send(Some(Box::new(run))).expect("the signature worker ended");
        } else {
            run();
        }
        rx
    }

    /// tsrs-only: once the frees queued so far are done, after each cycle (and the first build):
    /// - macOS: the allocator gives its freed memory back (`mi_collect(true)`), on every worker-pool thread and here.
    ///   mimalloc keeps much of what a cycle freed resident there (after a few full rebuilds of vscode, its
    ///   heap stood ~1 GB above the initial build), and purging at once on every free slows the cycles
    ///   themselves (`MIMALLOC_PURGE_DELAY=0`: the hub edit 1.3 -> 2.0 s). The pool's threads matter as much
    ///   as this one: what they allocated during the cycle is freed here, from another thread, and such a
    ///   block stays allocated in its page (unpurgeable) until the owning thread collects
    ///   (notes/watch-macos.md, "memory").
    pub(crate) fn after_cycle(&self) {
        self.run(|| {
            #[cfg(target_os = "macos")]
            {
                tsrs_compiler::worker_pool().broadcast(|_| tsrs_core::memsplit::heap_collect(true));
                tsrs_core::memsplit::heap_collect(true);
            }
        });
    }

    pub(crate) fn run(&self, job: impl FnOnce() + Send + 'db) {
        if let Some(tx) = &self.free {
            tx.send(Some(Box::new(job))).expect("the free thread ended");
        } else {
            job();
        }
    }

    // Ordinary CLI builds only: their completed programs can be freed independently. Watch-mode jobs must stay in
    // FIFO order, so they use `run`. Once the free thread falls behind, builders free their own programs instead of
    // retaining an unbounded number of programs in its queue.
    pub(crate) fn run_bounded(&self, max_pending: usize, job: impl FnOnce() + Send + 'db) {
        if self.free.is_none()
            || self
                .bounded_pending
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |pending| {
                    (pending < max_pending).then_some(pending + 1)
                })
                .is_err()
        {
            job();
            return;
        }
        let pending = Arc::clone(&self.bounded_pending);
        self.run(move || {
            job();
            pending.fetch_sub(1, Ordering::SeqCst);
        });
    }
}
