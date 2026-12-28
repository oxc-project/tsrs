// tsrs-only (Go's GC): what a watch session frees as it goes. The batch compiler leaks every parsed file
// (docs/PORTING.md "Memory model"); a watch session reparses each changed file every cycle, so without this a branch
// switch that rewrites a few thousand files keeps every old version (about 0.9 GB per switch on vscode).
//
// Each parsed file version gets a region of its own, as in the language server (tsrs_project parsecache.rs): the text,
// tree and binder data (`tsrs_compiler` fileregions.rs `bind`), and the file's lazily filled data (`arena::enter_owner`).
// A region is freed once nothing that is read again refers to its file. The session lists those referrers each cycle
// (`FileRegions::take_unreachable`); the programs it replaced refer to old versions too, so the regions are freed on
// the `Freer` thread after them.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::SourceFile;
use tsrs_contentmapper::{self as contentmapper, SourceFiles};
use tsrs_core::P;
use tsrs_core::arena::Region;
use tsrs_core::tspath::Path;
use tsrs_tsoptions::ParsedCommandLine;

/// The regions of the files a watch session parsed, by the address of the file.
#[derive(Default)]
pub struct FileRegions(Mutex<FxHashMap<usize, Region>>);

impl FileRegions {
    /// Runs `parse` (a compiler host's `get_source_file`) with a fresh region as the allocation target. `size` is the
    /// file's size on disk, for the region's first chunk.
    pub(crate) fn parse<'db>(
        &self,
        size: usize,
        parse: impl FnOnce() -> Option<P<'db, SourceFile<'db>>>,
    ) -> Option<P<'db, SourceFile<'db>>> {
        // Large slabs: the file is kept for the session or the build, while the programs whose loader parsed it on
        // this thread are freed long before. In the standard slabs their regions use, it would keep those slabs resident.
        let region = Region::new_in_large_slabs(first_chunk(size));
        let file = {
            let _scope = region.enter();
            parse()
        }?;
        region.trim();
        // A host that returned a file it had parsed before (none does today) keeps it where it is.
        if Region::containing(file.addr()).is_some_and(|r| r.ptr_eq(&region)) {
            self.0.lock().unwrap().insert(file.addr(), region);
        }
        Some(file)
    }

    /// `parse` with a fresh region, for a content-mapped file: its canonical and supplemental files share the region,
    /// which is freed once none of them is reachable.
    pub(crate) fn parse_content_mapped<'db>(
        &self,
        size: usize,
        parse: impl FnOnce() -> Result<SourceFiles<'db>, contentmapper::Error>,
    ) -> Result<SourceFiles<'db>, contentmapper::Error> {
        let region = Region::new(first_chunk(size));
        let files = {
            let _scope = region.enter();
            parse()
        }?;
        region.trim();
        let mut regions = self.0.lock().unwrap();
        for file in files.canonical.iter().chain(&files.supplemental) {
            if Region::containing(file.addr()).is_some_and(|r| r.ptr_eq(&region)) {
                regions.insert(file.addr(), region.clone());
            }
        }
        Ok(files)
    }

    /// Removes the regions of the files that are not in `live` and returns them, to be dropped once nothing that may
    /// still read those files runs (`Freer`).
    pub(crate) fn take_unreachable(&self, live: &FxHashSet<usize>) -> Vec<Region> {
        self.0
            .lock()
            .unwrap()
            .extract_if(|addr, _| !live.contains(addr))
            .map(|(_, region)| region)
            .collect()
    }
}

/// The regions of the configs a `-b --watch` session read, each with the path it is referenced by.
#[derive(Default)]
pub struct ConfigRegions(Mutex<Vec<(Path, P<ParsedCommandLine>, Region)>>);

impl ConfigRegions {
    pub(crate) fn insert(&self, path: Path, config: P<ParsedCommandLine>, region: Region) {
        self.0.lock().unwrap().push((path, config, region));
    }

    /// Removes the regions of the configs that are not in `current` and that `in_use` denies, and returns them, to be
    /// dropped as those of `FileRegions::take_unreachable`. `in_use` is asked only about replaced configs, so a cycle
    /// that replaced none does not look through the programs.
    pub(crate) fn take_unreachable(
        &self,
        current: &FxHashSet<usize>,
        in_use: impl Fn(&Path, P<ParsedCommandLine>) -> bool,
    ) -> Vec<Region> {
        self.0
            .lock()
            .unwrap()
            .extract_if(.., |(path, config, _)| {
                !current.contains(&config.addr()) && !in_use(path, *config)
            })
            .map(|(_, _, region)| region)
            .collect()
    }
}

/// A config a session replaces, in a region of its own: each has the whole list of root files. What it points to (its
/// options, syntax tree and errors) stays in the thread's arena, because configs reloaded from it share that.
pub fn config_in_region(config: ParsedCommandLine) -> (P<ParsedCommandLine>, Region) {
    let region = Region::new(4 << 10);
    let config = {
        let _scope = region.enter();
        P::new(config)
    };
    (config, region)
}

/// `config_in_region` for a config just parsed. One with content mappers is kept for the session, in no region: the
/// content mapper host refers to the mappers (`ProjectSpec::mappers`), which the configs reloaded from it share.
pub fn parsed_config_in_region(
    config: ParsedCommandLine,
) -> (P<ParsedCommandLine>, Option<Region>) {
    if !config.content_mappers().is_empty() {
        return (P::new(config), None);
    }
    let (config, region) = config_in_region(config);
    (config, Some(region))
}

// As tsrs_project parsecache.rs: text, AST and binder data take about 8 times the text.
fn first_chunk(text_len: usize) -> usize {
    text_len.saturating_mul(10).saturating_add(4 << 10).min(64 << 20)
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
