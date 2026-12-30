mod local;

pub use local::LocalChecker;
use std::sync::{Mutex, MutexGuard, OnceLock};

use rustc_hash::FxHashMap;
use tsrs_ast::{self as ast, Diagnostic, SourceFile};
use tsrs_core::{P, cores};

use crate::program::{Program, sort_and_deduplicate_diagnostics};
use crate::splitcheck;

pub use tsrs_checker::{Checker, Context, PooledChecker};

fn new_checker<'db>(program: &Program<'db>) -> Box<Checker<'db, 'db>> {
    tsrs_checker::new_checker_with_library(
        &program.db.checker,
        program.checker_host(),
        program.db.watch_bindings(),
    )
}

// checkerpool.go:24
// CheckerPool is implemented by the project system to provide checkers with
// request-scoped lifetime and reclamation. It returns a checker and a release
// function that must be called when the caller is done with the checker.
// The returned checker must not be accessed concurrently; each acquisition is exclusive.
// Acquisitions are not reentrant, even when they share a request ID. Callers must
// pass an already acquired checker to nested operations instead of acquiring again.
// If file is non-nil, the pool may use it as an affinity hint to return the same
// checker for the same file across calls.
//
// Go returns `(*checker.Checker, func())`; the Rust pool returns a `CheckerHandle` that derefs to the checker
// and runs the release function when dropped.
pub trait CheckerPool<'db>: Send + Sync {
    /// Invoke a query exactly once. Its types cannot outlive the checkout.
    fn with_checker(
        &self,
        ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
        run: &mut dyn for<'cx> FnMut(&mut Checker<'db, 'cx>),
    ) {
        run(&mut self.get_checker(ctx, file));
    }

    fn get_checker(
        &self,
        ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> CheckerHandle<'db, '_>;
}

/// Exclusive access to a checker until the handle is dropped. The handle borrows its pool.
pub struct CheckerHandle<'db, 'pool> {
    kind: CheckerHandleKind<'db, 'pool>,
}

enum CheckerHandleKind<'db, 'pool> {
    // Leave the checker's allocation scope before unlocking the slot.
    Locked {
        _overlay: Option<tsrs_core::sharedgraph::OverlayScope>,
        _scope: Option<CheckerScope>,
        guard: MutexGuard<'pool, Worker<'db>>,
    },
    // Taken exactly once by Drop to return the checker to the external pool.
    External(Option<ExternalLease<'db, 'pool>>),
}

struct ExternalLease<'db, 'pool> {
    checker: PooledChecker<'db, 'db>,
    release: Box<dyn FnOnce(PooledChecker<'db, 'db>) + 'pool>,
}

impl<'db, 'pool> CheckerHandle<'db, 'pool> {
    fn locked(mut guard: MutexGuard<'pool, Worker<'db>>, pool: &CheckerPoolImpl<'db>) -> Self {
        if !matches!(&*guard, Worker::Retained(_)) {
            let program = pool.program.upgrade().expect("checker pool outlived program");
            guard.ensure_retained(&program, pool.create_checkers());
        }
        let scope = guard.retained().enter();
        let overlay = crate::sharedgraph::enter_checker(guard.retained());
        CheckerHandle {
            kind: CheckerHandleKind::Locked { guard, _scope: scope, _overlay: overlay },
        }
    }

    /// Transfer an external pool's checker to the handle. On drop, including unwind,
    /// `release` receives ownership of the checker to return or dispose of it.
    pub fn external(
        checker: PooledChecker<'db, 'db>,
        release: impl FnOnce(PooledChecker<'db, 'db>) + 'pool,
    ) -> Self {
        let lease = ExternalLease { checker, release: Box::new(release) };
        Self { kind: CheckerHandleKind::External(Some(lease)) }
    }
}

impl<'db> std::ops::Deref for CheckerHandle<'db, '_> {
    type Target = Checker<'db, 'db>;
    fn deref(&self) -> &Checker<'db, 'db> {
        match &self.kind {
            CheckerHandleKind::Locked { guard, .. } => &guard.retained().checker,
            CheckerHandleKind::External(lease) => &lease.as_ref().unwrap().checker,
        }
    }
}

impl<'db> std::ops::DerefMut for CheckerHandle<'db, '_> {
    fn deref_mut(&mut self) -> &mut Checker<'db, 'db> {
        self.pooled()
    }
}

impl<'db> CheckerHandle<'db, '_> {
    /// Borrow the pool's owner when lending a checker to a resolver.
    pub fn pooled(&mut self) -> &mut PooledChecker<'db, 'db> {
        match &mut self.kind {
            CheckerHandleKind::Locked { guard, .. } => &mut guard.retained_mut().checker,
            CheckerHandleKind::External(lease) => &mut lease.as_mut().unwrap().checker,
        }
    }
}

impl Drop for CheckerHandle<'_, '_> {
    fn drop(&mut self) {
        if let CheckerHandleKind::External(lease) = &mut self.kind
            && let Some(ExternalLease { checker, release }) = lease.take()
        {
            release(checker);
        }
    }
}

// Checkers recurse deeply (the single-threaded CLI runs on a 512 MB stack); each checker thread gets the same.
pub(crate) const CHECKER_STACK_SIZE: usize = 512 << 20;

// Go core.WorkGroup. The callback may borrow stack data. Each live group needs
// exactly one worker per participant, including when its tasks meet at a barrier.
// A concurrent or nested group must never queue behind those participants.
fn run_work_group(single_threaded: bool, count: usize, task: impl Fn(usize) + Sync) {
    if single_threaded || count <= 1 {
        (0..count).for_each(task);
        return;
    }
    run_parallel_group(count, &task);
}

static CLI_DRIVER: OnceLock<std::thread::ThreadId> = OnceLock::new();

/// Identify the standalone compiler thread before it starts parsing.
pub fn register_cli_driver() {
    CLI_DRIVER.get_or_init(|| std::thread::current().id());
}

pub(crate) fn is_cli_driver() -> bool {
    CLI_DRIVER.get() == Some(&std::thread::current().id())
}

thread_local! {
    // None outside the command, Some(false) in an ineligible or nested command.
    static CLI_WORKERS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static IDLE_CHECKERS: std::cell::Cell<Option<rayon::ThreadPool>> = const { std::cell::Cell::new(None) };
}

/// Reuse the parser workers while checking one non-emitting command.
///
/// Only a single driver can borrow the group. Checkers on other threads keep their
/// own workers, including nested calls from a Rayon worker.
pub fn with_cli_workers<T>(enabled: bool, run: impl FnOnce() -> T) -> T {
    struct Reset(Option<bool>);
    impl Drop for Reset {
        fn drop(&mut self) {
            CLI_WORKERS.set(self.0);
        }
    }
    if !is_cli_driver() {
        return run();
    }
    let eligible = enabled
        && CLI_WORKERS.get().is_none()
        && usize::BITS == 64
        && !tsrs_core::NO_THREADS
        && max_memory() == 0
        && !checker_regions_forced()
        && rayon::current_thread_index().is_none()
        && !crate::sharedgraph::enabled()
        && !tsrs_core::memsplit::program_reports();
    // A nested command on this thread must not inherit the outer lease.
    let _reset = Reset(CLI_WORKERS.replace(Some(eligible)));
    run()
}

fn cli_workers(count: usize) -> Option<&'static rayon::ThreadPool> {
    if !matches!(CLI_WORKERS.try_with(std::cell::Cell::get), Ok(Some(true))) {
        return None;
    }
    let pool = crate::program::checker_workers()?;
    (pool.current_num_threads() >= count).then_some(pool)
}

fn run_parallel_group(count: usize, task: &(dyn Fn(usize) + Sync)) {
    struct WorkerState;
    impl Drop for WorkerState {
        fn drop(&mut self) {
            tsrs_ast::stop_id_blocks();
        }
    }

    let broadcast = |workers: &rayon::ThreadPool| {
        workers.broadcast(|worker| {
            if worker.index() < count {
                tsrs_ast::use_id_blocks();
                let _state = WorkerState;
                task(worker.index());
            }
        });
    };
    if let Some(workers) = cli_workers(count) {
        broadcast(workers);
        return;
    }

    // Check out the pool for the whole broadcast. Keep one idle group per
    // driver so successive phases of a build can reuse their deep stacks.
    let workers = IDLE_CHECKERS
        .take()
        .filter(|pool| pool.current_num_threads() == count)
        .unwrap_or_else(|| {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(count)
                .stack_size(CHECKER_STACK_SIZE)
                .thread_name(|_| "checker".into())
                .build()
                .expect("failed to start checker threads");
            assert_eq!(pool.current_num_threads(), count, "incomplete checker group");
            pool
        });
    // broadcast joins all tasks before returning or propagating a panic. A
    // failed group is dropped instead of being reused with dirty worker state.
    broadcast(&workers);
    IDLE_CHECKERS.set(Some(workers));
}

// A scoped pass returns only program data such as diagnostics and transformed
// files. A retained pass may also expose types for the rest of the program.
type FileAction<'a, 'db, 'cx> =
    dyn Fn(&mut PooledChecker<'db, 'cx>, usize, P<'db, SourceFile<'db>>) + Sync + 'a;

// Only a whole-program semantic pass may move or split files. Incremental
// diagnostics keep file order for attributing newly discovered globals.
// Other diagnostics may be followed by emit on the same checker.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckerPass {
    Semantic,
    Incremental,
    // References and emit can share the checking worker without exporting its types.
    Query,
    Other,
}

#[derive(Clone, Copy)]
enum InitialPass<'db> {
    Deferred,
    Assigned,
    Query(Option<P<'db, SourceFile<'db>>>),
}

#[derive(Clone, Copy)]
enum FilePass<'a, 'db> {
    Retained(&'a FileAction<'a, 'db, 'db>),
    Scoped(
        CheckerPass,
        &'a (dyn Fn(&mut PooledChecker<'db, '_>, usize, P<'db, SourceFile<'db>>) + Sync),
    ),
}

// Keep the callback and the checker on the same borrow when sharing the queue loop.
struct Batch<'a, 'db, 'cx> {
    checker: &'a mut PooledChecker<'db, 'cx>,
    action: &'a FileAction<'a, 'db, 'cx>,
    region: Option<&'a tsrs_core::arena::Region>,
}

type CheckerSlot<'db> = Mutex<Worker<'db>>;

// A worker owns its private graph through the last pass that uses it.
// A direct handle or shared seed needs program-lifetime data.
enum Worker<'db> {
    Scoped(LocalChecker<'db>),
    Retained(SlotChecker<'db>),
    // No checker has run on this watch slot yet.
    Pending,
    Finished,
}

impl<'db> Worker<'db> {
    fn new(program: &Program<'db>, scoped: bool, regions: bool) -> Self {
        if scoped {
            Self::Scoped(LocalChecker::new(program))
        } else {
            Self::Retained(SlotChecker::new(program, regions))
        }
    }

    fn activate(&mut self, program: &Program<'db>) {
        if matches!(*self, Self::Pending) {
            *self = Self::Scoped(LocalChecker::new(program));
        }
    }

    fn retained(&self) -> &SlotChecker<'db> {
        let Self::Retained(slot) = self else { unreachable!("direct checker expected") };
        slot
    }

    fn retained_mut(&mut self) -> &mut SlotChecker<'db> {
        let Self::Retained(slot) = self else { unreachable!("direct checker expected") };
        slot
    }

    fn ensure_retained(
        &mut self,
        program: &Program<'db>,
        state: &PoolWorkers<'db>,
    ) -> &mut SlotChecker<'db> {
        if !matches!(self, Self::Retained(_)) {
            if let Self::Scoped(local) = self {
                local.with(|c| state.collect_checker(c, false, InitialCounts::default()));
                *self = Self::Finished;
            }
            let mut slot = SlotChecker::new(
                program,
                program.checker_regions
                    || checker_regions_forced()
                    || program.checker_recycling && max_memory() > 0,
            );
            if !matches!(self, Self::Pending) {
                // The previous checker already counted this worker's globals.
                slot.initial = InitialCounts::of(&slot);
            }
            *self = Self::Retained(slot);
        }
        self.retained_mut()
    }

    // Consume a batch without exposing its private lifetime. The checker
    // that ran the global pass can move out of its slot. Later batches
    // borrow stack-owned storage until this call returns.
    fn run_batch(
        &mut self,
        program: &Program<'db>,
        state: &PoolWorkers<'db>,
        replacement: bool,
        run: impl for<'cx> FnOnce(&mut PooledChecker<'db, 'cx>) -> bool,
    ) -> bool {
        let mut local = match std::mem::replace(self, Self::Finished) {
            Self::Scoped(local) => local,
            Self::Finished => {
                let storage = tsrs_checker::CheckerStorage::new(program.db.checker.config);
                let mut c = PooledChecker::new(tsrs_checker::new_checker_with_library(
                    &storage,
                    program.checker_host(),
                    program.db.watch_bindings(),
                ));
                let initial =
                    if replacement { InitialCounts::default() } else { InitialCounts::of(&c) };
                let again = run(&mut c);
                state.collect_checker(&mut c, again, initial);
                return again;
            }
            Self::Retained(_) | Self::Pending => unreachable!("retained worker in a private batch"),
        };
        local.with(|c| {
            let again = run(c);
            state.collect_checker(c, again, InitialCounts::default());
            again
        })
    }

    fn visit(&mut self, f: impl for<'cx> FnOnce(&mut PooledChecker<'db, 'cx>)) {
        match self {
            Self::Retained(slot) => {
                let _scope = slot.enter();
                let _overlay = crate::sharedgraph::enter_checker(slot);
                f(&mut slot.checker);
            }
            Self::Scoped(local) => local.with(f),
            Self::Pending | Self::Finished => {}
        }
    }
}

// Direct handles and shared forks can return program-lifetime types.
pub struct SlotChecker<'db> {
    checker: PooledChecker<'db, 'db>,
    initial: InitialCounts,
    region: Option<tsrs_core::arena::Region>,
}

/// `SlotChecker::enter`.
pub type CheckerScope = tsrs_core::arena::ScratchScope;

impl<'db> SlotChecker<'db> {
    fn new(program: &Program<'db>, in_region: bool) -> SlotChecker<'db> {
        if !in_region {
            return SlotChecker {
                initial: InitialCounts::default(),
                checker: PooledChecker::new(new_checker(program)),
                region: None,
            };
        }
        let region = tsrs_core::arena::Region::new_scratch(0);
        tsrs_core::memsplit::register_region("checker", &region);
        let checker = {
            let _scope = region.enter_scratch();
            new_checker(program)
        };
        SlotChecker {
            initial: InitialCounts::default(),
            checker: PooledChecker::new(checker),
            region: Some(region),
        }
    }

    // A replacement for a retired checker: a fork of the frozen shared-graph seed when there is one (it starts with the
    // seed's graph instead of rebuilding it), else a fresh checker; in a region of its own either way.
    fn new_replacement(
        program: &Program<'db>,
        seed: Option<&crate::sharedgraph::Seed<'db>>,
    ) -> SlotChecker<'db> {
        let region = tsrs_core::arena::Region::new_scratch(0);
        let checker = {
            let _scope = region.enter_scratch();
            let fork = seed.and_then(crate::sharedgraph::Seed::fork);
            fork.unwrap_or_else(|| new_checker(program))
        };
        SlotChecker {
            initial: InitialCounts::default(),
            checker: PooledChecker::new(checker),
            region: Some(region),
        }
    }

    fn enter(&self) -> Option<CheckerScope> {
        self.region.as_ref().map(tsrs_core::arena::Region::enter_scratch)
    }
}

impl<'db> std::ops::Deref for SlotChecker<'db> {
    type Target = Checker<'db, 'db>;
    fn deref(&self) -> &Checker<'db, 'db> {
        &self.checker
    }
}

impl<'db> std::ops::DerefMut for SlotChecker<'db> {
    fn deref_mut(&mut self) -> &mut Checker<'db, 'db> {
        &mut self.checker
    }
}

// Reopening a finished worker recreates the global types. Keep that
// baseline separate from the live checker's IDs and cache bookkeeping.
#[derive(Clone, Copy, Default)]
struct InitialCounts {
    symbols: u32,
    types: u32,
    instantiations: u32,
}

impl InitialCounts {
    fn of(c: &Checker<'_, '_>) -> Self {
        Self {
            symbols: c.symbol_count,
            types: c.type_count,
            instantiations: c.total_instantiation_count,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CheckerStats {
    pub(crate) symbols: u64,
    pub(crate) types: u64,
    pub(crate) instantiations: u64,
    pub(crate) lazy_members: tsrs_core::lazymembers::LazyMemberStats,
}

impl CheckerStats {
    fn add(&mut self, checker: &Checker<'_, '_>, initial: InitialCounts) {
        self.symbols += u64::from(checker.symbol_count - initial.symbols);
        self.types += u64::from(checker.type_count - initial.types);
        self.instantiations +=
            u64::from(checker.total_instantiation_count - initial.instantiations);
        self.lazy_members.add(&checker.lazy_member_stats);
    }
}

// Global diagnostics and counters retained after dropping a batch or a
// shared graph fork. The pool adds them to those of the live checkers.
#[derive(Default)]
pub struct RetiredCheckers<'db> {
    count: usize,
    global_diagnostics: Vec<P<'db, Diagnostic<'db>>>,
    /// What each retired checker reported in later files than the one it was checking
    /// (`take_cross_file_diagnostics`).
    cross_file_diagnostics: Vec<P<'db, Diagnostic<'db>>>,
    stats: CheckerStats,
}

// With `--maxMemory`, a checker's relation caches are emptied between two files once they hold this many
// entries (`TSRS_RELATION_CACHE_LIMIT` overrides it, for tests). They are memos of yes/no answers, rebuilt on demand;
// on the 38k-file codebase they are a quarter of a checker's heap, and emptying them at 2M entries lowers the peak by
// 5.7% for 2.2% more instructions without retiring anything (notes/mem-recycle-checkers.md). Only in this mode: an
// emptier cache leaves the relater more of its complexity budget (`check_type_related_to_ex`), which could move a
// TS2859 boundary.
fn relation_cache_limit() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("TSRS_RELATION_CACHE_LIMIT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2_000_000)
    })
}

// With `--maxMemory`, checkers prioritize eligible leaves after heavy files.
// `TSRS_LEAVES_FIRST=0` keeps the plain order, for measurement.
fn leaves_first() -> bool {
    static S: OnceLock<bool> = OnceLock::new();
    *S.get_or_init(|| std::env::var("TSRS_LEAVES_FIRST").map_or(true, |v| v != "0"))
}

// tsrs-only, opt-in: `--maxMemory <size>` (CLI) or TSRS_MAX_MEMORY=<size>: a target for the process's memory
// (`memsplit::process_memory`). In the type-check pass of a program that allows it
// (`ProgramOptions::checker_recycling`), once the process is above it the checker holding the largest region is
// retired between two files and the rest of its queue goes to a fresh checker (`retire_checker`;
// notes/mem-recycle-checkers.md). A target below what the front end and fresh checkers hold cannot be met; checkers
// smaller than `RETIRE_MIN` are never retired, so such a target costs retirements but does not thrash. Unset: never.
static CLI_MAX_MEMORY: OnceLock<usize> = OnceLock::new();

/// `--maxMemory`: a size with an optional `K`, `M` or `G` suffix (binary units; `B` after it is allowed); a bare
/// number is MiB. None if it does not parse.
pub fn parse_memory_size(v: &str) -> Option<usize> {
    let v = v.trim();
    let v = v
        .strip_suffix(['b', 'B'])
        .filter(|s| s.ends_with(|c: char| c.is_ascii_alphabetic()))
        .unwrap_or(v);
    let (num, shift) = match v.chars().last()?.to_ascii_uppercase() {
        'K' => (&v[..v.len() - 1], 10),
        'M' => (&v[..v.len() - 1], 20),
        'G' => (&v[..v.len() - 1], 30),
        _ => (v, 20),
    };
    let n: f64 = num.trim().parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)?;
    Some((n * (1u64 << shift) as f64) as usize)
}

pub fn set_max_memory_from_cli(bytes: usize) {
    let _ = CLI_MAX_MEMORY.set(bytes);
}

// The target in bytes (0: off).
pub(super) fn max_memory() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| {
        CLI_MAX_MEMORY
            .get()
            .copied()
            .or_else(|| parse_memory_size(&std::env::var("TSRS_MAX_MEMORY").ok()?))
            .unwrap_or(0)
    })
}

// `TSRS_CHECKER_REGIONS=1` also enables scratch scopes for retained
// checkers in a one-shot run. Typed records still belong to their graphs.
fn checker_regions_forced() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TSRS_CHECKER_REGIONS").is_some_and(|v| v == "1"))
}

// A checker whose records and link tables hold less than this is never retired (`TSRS_RETIRE_MIN=<size>` overrides it, for tests):
// a fresh checker rebuilds ~200-300 MiB of library and shared-module types on the 38k-file codebase, so retiring
// smaller ones costs that again for little memory.
fn retire_min() -> usize {
    static MIN: OnceLock<usize> = OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("TSRS_RETIRE_MIN")
            .ok()
            .and_then(|v| parse_memory_size(&v))
            .unwrap_or(128 << 20)
    })
}

pub struct PoolState {
    // The checker that runs each program file: the static assignment until stealing moves a file to the checker that
    // checks it, so later passes over the file (declaration diagnostics, emit) use the checker that has its state.
    owners: Vec<std::sync::atomic::AtomicU32>,
    // Whether the checker in `owners` has done work on each program file: answered a query for it (get_checker_for_file)
    // or run it in a pass. Stealing leaves such a file to that checker (`pin_touched`).
    touched: Vec<std::sync::atomic::AtomicBool>,
    // The static assignment `owners` started from, for a program that reuses this one (`inherited_associations`).
    pub associations: Vec<usize>,
    // Estimated work per program file (checked_file_weights), what stealing balances.
    weights: Vec<i64>,
    // The deep files (deep_files), by program file index; empty when none are marked.
    deep: Vec<u32>,
}

struct PoolWorkers<'db> {
    assignment: OnceLock<PoolState>,
    /// The shared graph is on (sharedgraph.rs): the type-check pass starts the seed and turns its checkers into forks.
    shared_graph: bool,
    seed: Option<Box<crate::sharedgraph::Seed<'db>>>,
    checkers: Box<[CheckerSlot<'db>]>,
    // Program file index of each file.
    file_indices: FxHashMap<P<'db, SourceFile<'db>>, usize>,
    // A checker that sees a file's diagnostics collected can resume publishing (sharedresults.rs).
    collected: Vec<std::sync::atomic::AtomicBool>,
    // TSRS_FILE_TIMES only: per checked file (or piece of a split file), in completion order.
    file_times: Mutex<Vec<FileTime<'db>>>,
    // Cost cache only: (file, thread CPU seconds) per checked file, per checker pass.
    file_cpu: Mutex<Vec<(P<'db, SourceFile<'db>>, f64)>>,
    // Whether checkers live in regions and the type-check pass may retire them (`max_memory`).
    recycle: bool,
    retired: Mutex<RetiredCheckers<'db>>,
}

// TSRS_FILE_TIMES=<path> (experiments): after checking, write one line per file run by a checker group:
// checker, seconds, thread CPU seconds, node count, text length, import count, file name, the file's node-kind
// histogram (`Kind=count` pairs), start in seconds from the start of its pass, the queue it was taken from (another
// checker's when stolen) and its scheduling weight, for fitting assignment cost models and drawing the pass offline.
pub(crate) fn file_times_path<'db>() -> Option<&'db str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| std::env::var("TSRS_FILE_TIMES").ok().filter(|v| !v.is_empty())).as_deref()
}

pub(crate) fn write_file_times(program: &Program<'_>) {
    fn count_kinds<'db>(node: P<'db, tsrs_ast::Node<'db>>, counts: &mut [u32]) {
        counts[node.kind() as usize] += 1;
        node.for_each_child(&mut |child| {
            count_kinds(child, counts);
            false
        });
    }

    use std::fmt::Write;
    let (Some(path), Some(state)) =
        (file_times_path(), program.compiler_checker_pool().and_then(|pool| pool.state.get()))
    else {
        return;
    };
    let mut out = String::new();
    for t in state.file_times.lock().unwrap().iter() {
        let file = t.file;
        let mut counts = vec![0u32; tsrs_ast::Kind::Count as usize + 1];
        count_kinds(file.as_node(), &mut counts);
        let _ = write!(
            out,
            "{}\t{:.6}\t{:.6}\t{}\t{}\t{}\t{}\t",
            t.checker,
            t.seconds,
            t.cpu,
            file.node_count.get(),
            file.text().len(),
            file.imports().len(),
            file.file_name()
        );
        for (kind, &count) in counts.iter().enumerate().filter(|&(_, &c)| c > 0) {
            let _ = write!(out, "{:?}={count} ", tsrs_ast::Kind::from_i16(kind as i16));
        }
        let _ = writeln!(out, "\t{:.6}\t{}\t{}", t.start, t.queue, t.weight);
    }
    std::fs::write(path, out).expect("TSRS_FILE_TIMES");
}

// One TSRS_FILE_TIMES record (see `file_times_path`).
struct FileTime<'db> {
    file: P<'db, SourceFile<'db>>,
    checker: usize,
    seconds: f64,
    cpu: f64,
    start: f64,
    queue: usize,
    weight: u64,
}

// CPU time of the calling thread: used by the per-file timing and checker-cost-cache tools.
#[cfg(all(
    unix,
    not(any(
        target_os = "solaris",
        target_os = "illumos",
        target_os = "horizon",
        target_os = "netbsd",
        target_os = "redox",
        target_os = "vita"
    ))
))]
pub(crate) fn thread_cpu_seconds() -> f64 {
    use rustix::time::{ClockId, clock_gettime};
    let ts = clock_gettime(ClockId::ThreadCPUTime);
    (ts.tv_nsec as f64).mul_add(1e-9, ts.tv_sec as f64)
}

#[cfg(not(all(
    unix,
    not(any(
        target_os = "solaris",
        target_os = "illumos",
        target_os = "horizon",
        target_os = "netbsd",
        target_os = "redox",
        target_os = "vita"
    ))
)))]
pub(crate) fn thread_cpu_seconds() -> f64 {
    0.0
}

pub struct CheckerPoolImpl<'db> {
    program: std::sync::Weak<Program<'db>>,
    checker_count: usize,
    single_threaded: bool,
    state: OnceLock<PoolWorkers<'db>>,
    // tsrs-only: the file assignment of the pool of the program this one reuses (`inherited_associations`), and its
    // deep files: the import graph is the same.
    pub inherited_associations: Option<Vec<usize>>,
    inherited_deep: Vec<u32>,
    associations: Option<Vec<usize>>, // from ProgramFactories.AssignCheckers, if set
}

impl Drop for CheckerPoolImpl<'_> {
    fn drop(&mut self) {
        use rayon::prelude::*;

        // The last owner has exclusive access to all slots. Release independent
        // checkers on existing workers and join before Program drops their inputs.
        // Keep region and shared-seed teardown in the original order.
        if self.single_threaded
            || std::thread::panicking()
            || rayon::current_thread_index().is_some()
        {
            return;
        }
        let Some(state) = self.state.get_mut() else { return };
        if state.shared_graph
            || state.recycle
            || state.checkers.len() < 2
            || state.checkers.iter_mut().any(
                |slot| !matches!(slot.get_mut(), Ok(Worker::Retained(s)) if s.region.is_none()),
            )
        {
            return;
        }

        let mut release = |workers: &rayon::ThreadPool| {
            let slots = std::mem::take(&mut state.checkers).into_vec();
            workers.install(move || slots.into_par_iter().for_each(drop));
        };
        if let Some(workers) = cli_workers(self.checker_count) {
            release(workers);
            return;
        }

        // A library caller can release a program on another thread, during
        // TLS shutdown, or inside a group. Fall back to ordinary drop there.
        let _ = IDLE_CHECKERS.try_with(|idle| {
            if let Some(workers) = idle.take() {
                release(&workers);
                idle.set(Some(workers));
            }
        });
    }
}

/*
Checker association is a balanced graph-partitioning problem:

  - A vertex is a source file.
  - An undirected edge connects two files for each resolved, in-program import
    entry between them. Multiple entries may connect the same pair and therefore
    strengthen their affinity. Self-imports and unresolved or external targets do
    not create edges.
  - A partition is a checker with its own symbol, type, and instantiation caches.

Putting related files on the same checker reduces duplicated cache construction,
but concentrating too many roots on one checker increases the parallel critical
path. We use weighted FENNEL to trade off those objectives:

  affinity(partition) - alpha * incrementalLoadPenalty(partition)

See Tsourakakis et al., "FENNEL: Streaming Graph Partitioning for Massive Scale
Graphs", WSDM 2014. FENNEL is sensitive to stream order, so stream order is part
of the policy below, rather than an incidental implementation detail.
*/

// These are empirical, project-independent operating points (see the Go source for the sweep).
const CHECKER_ASSOCIATION_TEXT_WEIGHT_DIVISOR: i64 = 100;
const CHECKER_ASSOCIATION_SOURCE_FILE_WEIGHT_MULTIPLIER: i64 = 4;
const CHECKER_ASSOCIATION_BALANCE_PENALTY_MULTIPLIER: i64 = 16;
const CHECKER_ASSOCIATION_PRIORITIZED_SOURCE_PENALTY: i64 = 12;
const CHECKER_ASSOCIATION_STRONG_BALANCE_MIN_CHECKER_COUNT: usize = 4;

struct CheckerAssociationPolicy {
    prioritize_source_files: bool,
    source_file_weight_multiplier: i64,
    balance_penalty_multiplier: i64,
}

fn get_checker_association_policy(
    total_weight: i64,
    declaration_weight: i64,
    checker_count: usize,
) -> CheckerAssociationPolicy {
    if should_prioritize_source_files(total_weight, declaration_weight, checker_count) {
        return CheckerAssociationPolicy {
            prioritize_source_files: true,
            source_file_weight_multiplier: 1,
            balance_penalty_multiplier: CHECKER_ASSOCIATION_PRIORITIZED_SOURCE_PENALTY,
        };
    }
    if checker_count >= CHECKER_ASSOCIATION_STRONG_BALANCE_MIN_CHECKER_COUNT {
        return CheckerAssociationPolicy {
            prioritize_source_files: false,
            source_file_weight_multiplier: CHECKER_ASSOCIATION_SOURCE_FILE_WEIGHT_MULTIPLIER,
            balance_penalty_multiplier: CHECKER_ASSOCIATION_BALANCE_PENALTY_MULTIPLIER,
        };
    }
    CheckerAssociationPolicy {
        prioritize_source_files: false,
        source_file_weight_multiplier: 1,
        balance_penalty_multiplier: 1,
    }
}

// getCheckerAssociationsInOrder partitions the import graph using a weighted adaptation
// of FENNEL's streaming graph-partitioning objective with gamma = 3/2. A None order means
// stable program order. Ties are deterministic.
#[expect(
    clippy::float_cmp,
    reason = "Exact score ties preserve the deterministic scheduling tie-breaker."
)]
fn get_checker_associations_in_order(
    file_weights: &[i64],
    adjacent_files: &[Vec<usize>],
    file_order: Option<&[usize]>,
    checker_count: usize,
    penalty_multiplier: i64,
    mut affinity: Option<&mut crate::affinity::ModuleAffinity>,
) -> Vec<usize> {
    if file_weights.is_empty() {
        return Vec::new();
    }

    let mut total_weight: i64 = 0;
    let mut max_file_weight: i64 = 0;
    let mut edge_count: i64 = 0;
    for (i, &weight) in file_weights.iter().enumerate() {
        total_weight += weight;
        max_file_weight = max_file_weight.max(weight);
        edge_count += adjacent_files[i].len() as i64;
    }

    let mut associations: Vec<Option<usize>> = vec![None; file_weights.len()];
    let mut checker_weights: Vec<i64> = vec![0; checker_count];
    let checker_count_i = checker_count as i64;
    let average_checker_weight = (total_weight + checker_count_i - 1) / checker_count_i;
    let max_checker_weight =
        max_file_weight.max(average_checker_weight + average_checker_weight / 100);
    let total_weight_float = total_weight as f64;
    let alpha = penalty_multiplier as f64 * (edge_count / 2) as f64 * (checker_count as f64).sqrt()
        / (total_weight_float * total_weight_float.sqrt());
    let mut neighbor_counts: Vec<i64> = vec![0; checker_count];

    for position in 0..file_weights.len() {
        let file_index = match file_order {
            Some(order) => order[position],
            None => position,
        };

        neighbor_counts.fill(0);
        for &adjacent_file in &adjacent_files[file_index] {
            if let Some(checker_index) = associations[adjacent_file] {
                neighbor_counts[checker_index] += 1;
            }
        }

        // tsrs-only: the locality assignment also counts the modules a group shares with each checker (affinity.rs).
        let module_affinities = affinity.as_deref_mut().map(|a| a.affinities(file_index));
        let mut best_checker = None;
        let mut best_score = f64::NEG_INFINITY;
        for (checker_index, &checker_weight) in checker_weights.iter().enumerate() {
            if checker_weight + file_weights[file_index] > max_checker_weight {
                continue;
            }
            let old_weight = checker_weight as f64;
            let new_weight = (checker_weight + file_weights[file_index]) as f64;
            let new_penalty = new_weight * new_weight.sqrt();
            let old_penalty = old_weight * old_weight.sqrt();
            let penalty = alpha * (new_penalty - old_penalty);
            let score = neighbor_counts[checker_index] as f64 - penalty
                + module_affinities.map_or(0.0, |a| a[checker_index]);
            if score > best_score
                || score == best_score
                    && best_checker.is_none_or(|best| checker_weight < checker_weights[best])
            {
                best_checker = Some(checker_index);
                best_score = score;
            }
        }
        if best_checker.is_none() {
            best_checker = Some(0);
            best_checker = checker_weights[1..].iter().enumerate().fold(
                best_checker,
                |mut best_checker, (checker_index, &checker_weight)| {
                    if checker_weight < checker_weights[best_checker.unwrap()] {
                        best_checker = Some(checker_index + 1);
                    }

                    best_checker
                },
            );
        }
        let best_checker = best_checker.unwrap();
        associations[file_index] = Some(best_checker);
        checker_weights[best_checker] += file_weights[file_index];
        if let Some(affinity) = affinity.as_deref_mut() {
            affinity.place(file_index, best_checker);
        }
    }
    associations.into_iter().map(Option::unwrap).collect()
}

// getCheckerAssociationOrder places source files before declarations and orders each group by
// descending estimated work. Returning None preserves program order.
fn get_checker_association_order(
    file_weights: &[i64],
    is_declaration_file: &[bool],
    prioritize_source_files: bool,
) -> Option<Vec<usize>> {
    if !prioritize_source_files {
        return None;
    }
    let mut file_order: Vec<usize> = (0..file_weights.len()).collect();
    file_order.sort_by(|&left, &right| {
        if is_declaration_file[left] != is_declaration_file[right] {
            return if is_declaration_file[left] {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            };
        }
        if file_weights[left] != file_weights[right] {
            return file_weights[right].cmp(&file_weights[left]);
        }
        left.cmp(&right)
    });
    Some(file_order)
}

fn get_checker_association_base_weight(node_count: i64, text_length: i64) -> i64 {
    (node_count + text_length / CHECKER_ASSOCIATION_TEXT_WEIGHT_DIVISOR).max(1)
}

// shouldPrioritizeSourceFiles reports whether all declaration-file base work is at
// most half of one average checker load.
fn should_prioritize_source_files(
    total_weight: i64,
    declaration_weight: i64,
    checker_count: usize,
) -> bool {
    declaration_weight * checker_count as i64 * 2 <= total_weight
}

// getCheckerAssociationWeights combines local syntax work with syntactic import fanout.
fn get_checker_association_weights(base_weights: &[i64], import_counts: &[i64]) -> Vec<i64> {
    let mut total_base_weight: i64 = 0;
    let mut total_imports: i64 = 0;
    for (i, &base_weight) in base_weights.iter().enumerate() {
        total_base_weight += base_weight;
        total_imports += import_counts[i];
    }
    let mut import_weight: i64 = 0;
    if total_imports > 0 {
        import_weight = (total_base_weight / total_imports).max(1);
    }
    base_weights
        .iter()
        .enumerate()
        .map(|(i, &base_weight)| base_weight + import_counts[i] * import_weight)
        .collect()
}

impl<'db> CheckerPoolImpl<'db> {
    // checkerpool.go:305 newCheckerPool / checkerpool.go:309 newCheckerPoolWithTracing (tracing is not ported).
    pub fn new(
        program: &Program<'db>,
        previous: Option<&CheckerPoolImpl<'db>>,
    ) -> CheckerPoolImpl<'db> {
        CheckerPoolImpl::new_with_assignment(program, previous, None)
    }

    // checkerpool.go:316
    // newCheckerPoolWithAssignment is newCheckerPoolWithTracing with the checker
    // of each file given by assign, if set; see ProgramFactories.AssignCheckers.
    pub fn new_with_assignment(
        program: &Program<'db>,
        previous: Option<&CheckerPoolImpl<'db>>,
        assign: Option<&(dyn Fn(&[P<'db, SourceFile<'db>>]) -> Vec<usize> + Send + Sync)>,
    ) -> CheckerPoolImpl<'db> {
        let mut associations = None;
        let checker_count = if let Some(assign) = assign {
            let assigned = assign(&program.files);
            let checker_count = assigned.iter().max().map_or(1, |&max| max + 1);
            associations = Some(assigned);
            checker_count
        } else {
            // Go's default is a constant 4; tsrs picks it per machine and program (default_checker_count).
            let checker_count: i64 = if program.single_threaded() {
                1
            } else if let Some(c) = program.options().checkers {
                c
            } else if program.build_checkers {
                fast_build_checkers(cores::available() as i64, checked_file_count(program))
            } else {
                default_checker_count(program)
            };
            // Go `max(min(checkerCount, len(files), 256), 1)` on int: a negative or zero count is one checker.
            checker_count.min(program.files.len() as i64).clamp(1, 256) as usize
        };

        let (inherited_associations, inherited_deep) = previous
            .filter(|_| associations.is_none())
            .and_then(|previous| inherited_associations(program, checker_count, previous))
            .map_or((None, Vec::new()), |(associations, deep)| (Some(associations), deep));
        CheckerPoolImpl {
            program: program.downgrade(),
            checker_count,
            single_threaded: program.single_threaded() || checker_count == 1,
            state: OnceLock::new(),
            inherited_associations,
            inherited_deep,
            associations,
        }
    }

    // checkerpool.go:331
    // GetChecker implements CheckerPool. When file is non-nil, returns the checker
    // associated with that file; otherwise returns the first checker.
    fn get_checker_exclusive(
        &self,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> CheckerHandle<'db, '_> {
        if let Some(file) = file {
            return self.get_checker_for_file_exclusive(file);
        }
        let state = self.create_checkers();
        CheckerHandle::locked(state.checkers[0].lock().unwrap(), self)
    }

    // checkerpool.go:346
    // getCheckerForFileNonExclusive returns the checker for the given file without locking.
    // This is only safe when the caller guarantees no concurrent access to the same checker,
    // e.g. for read-only operations like obtaining an emit resolver.
    // Rust hands out `&mut Checker` only under the checker's lock, so this locks like the exclusive variant.
    pub(crate) fn get_checker_for_file_non_exclusive(
        &self,
        file: P<'db, SourceFile<'db>>,
    ) -> CheckerHandle<'db, '_> {
        self.get_checker_for_file_exclusive(file)
    }

    fn file_slot(&self, file: P<'db, SourceFile<'db>>) -> &CheckerSlot<'db> {
        let state = self.create_checkers();
        let i = *state.file_indices.get(&file).expect("a file of the program");
        let assignment = self.assignment(state);
        assignment.touch(i);
        &state.checkers[assignment.owner_at(i)]
    }

    // checkerpool.go:351
    pub(crate) fn get_checker_for_file_exclusive(
        &self,
        file: P<'db, SourceFile<'db>>,
    ) -> CheckerHandle<'db, '_> {
        CheckerHandle::locked(self.file_slot(file).lock().unwrap(), self)
    }

    // checkerpool.go:362
    // getCheckerNonExclusive returns the first checker without locking (locks in Rust, see above).
    pub(crate) fn get_checker_non_exclusive(&self) -> CheckerHandle<'db, '_> {
        let state = self.create_checkers();
        CheckerHandle::locked(state.checkers[0].lock().unwrap(), self)
    }

    // A global diagnostic needs every checker, but no per-file scheduling data.
    // Preserve the usual overlap with leaf preparation when checking may follow.
    fn assign_files(&self, program: &Program<'db>, concurrent: bool) -> PoolState {
        let weights =
            if self.checker_count > 1 { checked_file_weights(program) } else { Vec::new() };
        let (associations, deep) = match (&self.associations, &self.inherited_associations) {
            (Some(associations), _) => (associations.clone(), Vec::new()),
            (None, Some(associations)) => (associations.clone(), self.inherited_deep.clone()),
            (None, None) => tsrs_core::phases::time(
                program.options().diagnostics_enabled(),
                "Checkers: assign files",
                || compute_associations(program, self.checker_count, &weights, concurrent),
            ),
        };
        let owners =
            associations.iter().map(|&c| std::sync::atomic::AtomicU32::new(c as u32)).collect();
        let touched = std::iter::repeat_with(|| std::sync::atomic::AtomicBool::new(false))
            .take(associations.len())
            .collect();

        PoolState { owners, touched, associations, weights, deep }
    }

    fn assignment<'a>(&self, workers: &'a PoolWorkers<'db>) -> &'a PoolState {
        workers.assignment.get_or_init(|| {
            let program = self.program.upgrade().expect("checker pool outlived program");
            // A later request can be on a parser worker. Never submit nested
            // work to its pool while holding the assignment initialization lock.
            self.assign_files(&program, false)
        })
    }

    fn create_checkers(&self) -> &PoolWorkers<'db> {
        self.init_workers(InitialPass::Assigned)
    }

    // checkerpool.go:367
    fn init_workers(&self, first: InitialPass<'db>) -> &PoolWorkers<'db> {
        let defer_assignment = matches!(first, InitialPass::Deferred);
        let program = &*self.program.upgrade().expect("checker pool outlived program");
        self.state.get_or_init(|| {
            if tsrs_core::ptr::shared_check::enabled() {
                // Each file publishes its records as binding completes.
                // Snapshot any permanent allocations separately.
                tsrs_core::ptr::shared_check::thaw();
                program.bind_source_files();
                tsrs_core::ptr::shared_check::freeze_shared_objects();
            }
            if tsrs_core::memsplit::program_reports() {
                tsrs_core::memsplit::report("parse end");
            }
            // The file graph owns all parser and binder records. A checker
            // starts its own graph and needs no handoff from the parse pool.
            if !self.single_threaded && self.checker_count > 1 {
                crate::fileregions::force_shared_lists(program);
            }
            // Also with one checker, which is what `--fast` starts on one core; not with `--singleThreaded`.
            let recycle =
                program.checker_recycling && !program.single_threaded() && max_memory() > 0;
            let shared = crate::sharedgraph::enabled() && !program.single_threaded();
            let files = &program.files;
            let file_indices: FxHashMap<P<'db, SourceFile<'db>>, usize> =
                files.iter().enumerate().map(|(i, &f)| (f, i)).collect();
            let create_and_assign = || {
                let create_start =
                    tsrs_core::phases::Timer::new(program.options().diagnostics_enabled());
                tsrs_checker::links::set_multiple_checkers(self.checker_count > 1);
                tsrs_checker::Checker::note_shared_results_checker_count(
                    program.checker_host().as_ref(),
                    self.checker_count,
                );
                let build = program.scoped_build_checkers();
                let use_scoped = build
                    || !shared
                        && program.options().no_emit.is_true()
                        && !program.options().get_emit_declarations()
                        && (program.checker_recycling || program.checker_regions);
                // A watch edit can touch just one file. Keep the full assignment
                // and defer idle slots until they first receive a file.
                // Create one owner now so that global diagnostics always have
                // a checker, even when the file pass is canceled.
                if let InitialPass::Query(Some(file)) = first
                    && build
                    && program.db.watch_bindings().is_some()
                    && !program.options().diagnostics_enabled()
                    && let Some(&i) = file_indices.get(&file)
                {
                    let assignment = self.assign_files(program, true);
                    let owner = assignment.owner_at(i);
                    let checkers = (0..self.checker_count)
                        .map(|index| {
                            Mutex::new(if index == owner {
                                Worker::Scoped(LocalChecker::new(program))
                            } else {
                                Worker::Pending
                            })
                        })
                        .collect();
                    return (checkers, OnceLock::from(assignment));
                }
                let slots: Vec<Mutex<Option<Worker<'db>>>> =
                    std::iter::repeat_with(|| Mutex::new(None)).take(self.checker_count).collect();
                // With the shared graph (sharedgraph.rs) the pool's checkers are plain until the type-check pass makes
                // them forks of the seed.
                run_work_group(self.single_threaded, self.checker_count, |i| {
                    let c = Worker::new(
                        program,
                        use_scoped,
                        recycle || program.checker_regions || checker_regions_forced(),
                    );

                    *slots[i].lock().unwrap() = Some(c);
                });
                let checkers: Box<[CheckerSlot<'db>]> = slots
                    .into_iter()
                    .map(|s| Mutex::new(s.into_inner().unwrap().unwrap()))
                    .collect();
                create_start.record("Checkers: create");
                let assignment = if defer_assignment {
                    OnceLock::new()
                } else {
                    OnceLock::from(self.assign_files(program, true))
                };
                (checkers, assignment)
            };
            // tsrs-only: the CLI's leaf classification reads only the loaded program; it runs meanwhile
            // (fileregions.rs `prepare`).
            let (checkers, assignment) = if !defer_assignment
                && program.leaf_files != crate::fileregions::LeafMode::Off
                && !self.single_threaded
            {
                std::thread::scope(|s| {
                    let prepare = s.spawn(|| crate::fileregions::prepare(program));
                    let created = create_and_assign();
                    prepare.join().unwrap();
                    created
                })
            } else {
                create_and_assign()
            };

            let collected = std::iter::repeat_with(|| std::sync::atomic::AtomicBool::new(false))
                .take(files.len())
                .collect();
            PoolWorkers {
                assignment,
                shared_graph: shared,
                seed: shared.then(|| {
                    Box::new(crate::sharedgraph::Seed::new(
                        checkers[0].lock().unwrap().retained().type_count,
                    ))
                }),
                checkers,
                file_indices,
                collected,
                file_times: Mutex::new(Vec::new()),
                file_cpu: Mutex::new(Vec::new()),
                recycle,
                retired: Mutex::new(RetiredCheckers::default()),
            }
        })
    }

    pub fn state(&self) -> &PoolState {
        self.assignment(self.create_checkers())
    }

    pub(crate) fn stats(&self) -> CheckerStats {
        let state = self.create_checkers();
        let mut stats = state.retired.lock().unwrap().stats;
        for slot in &state.checkers {
            let mut worker = slot.lock().unwrap();
            let initial = match &*worker {
                Worker::Retained(slot) => slot.initial,
                _ => InitialCounts::default(),
            };
            worker.visit(|c| stats.add(c, initial));
        }
        stats
    }

    // checkerpool.go:451
    // Runs `cb` for each checker in the pool concurrently, locking and unlocking checker mutexes as it goes,
    // making it safe to call `forEachCheckerParallel` from many threads simultaneously.
    pub(crate) fn for_each_checker_parallel(
        &self,
        cb: impl Fn(usize, &mut Checker<'db, 'db>) + Sync,
    ) {
        let state = self.create_checkers();
        let run = |idx: usize| {
            let mut c = CheckerHandle::locked(state.checkers[idx].lock().unwrap(), self);
            cb(idx, &mut c);
        };
        run_work_group(self.single_threaded, state.checkers.len(), run);
    }

    pub(crate) fn collect_census(&self) {
        self.visit_workers(self.create_checkers(), |_, c| c.census_collect());
    }

    fn visit_workers(
        &self,
        state: &PoolWorkers<'db>,
        cb: impl Fn(usize, &mut Checker<'db, '_>) + Sync,
    ) {
        let run = |idx: usize| state.checkers[idx].lock().unwrap().visit(|c| cb(idx, c));
        run_work_group(self.single_threaded, state.checkers.len(), run);
    }

    // checkerpool.go:464
    pub(crate) fn get_global_diagnostics(
        &self,
        globals_only: bool,
    ) -> Vec<P<'db, Diagnostic<'db>>> {
        // Keep observable assignment side effects even when there is no semantic pass.
        let defer = globals_only
            && self.associations.is_none()
            && self.inherited_associations.is_none()
            && CLI_CHECKER_ASSIGNMENT.get().is_none()
            && std::env::var_os("TSRS_CHECKER_ASSIGNMENT").is_none()
            && std::env::var_os("TSRS_ASSIGNMENT_DUMP").is_none()
            && checker_cost_cache_path().is_none();
        let state =
            self.init_workers(if defer { InitialPass::Deferred } else { InitialPass::Assigned });
        let global_diagnostics: Vec<Mutex<Vec<P<'db, Diagnostic<'db>>>>> =
            std::iter::repeat_with(|| Mutex::new(Vec::new())).take(state.checkers.len()).collect();
        self.visit_workers(state, |idx, checker| {
            *global_diagnostics[idx].lock().unwrap() = checker.get_global_diagnostics();
        });
        let mut all: Vec<P<'db, Diagnostic<'db>>> =
            global_diagnostics.into_iter().flat_map(|d| d.into_inner().unwrap()).collect();
        all.extend_from_slice(&state.retired.lock().unwrap().global_diagnostics);
        sort_and_deduplicate_diagnostics(&all)
    }

    /// Drain diagnostics from retired and live checkers after all workers have joined.
    pub(crate) fn take_cross_file_diagnostics(&self) -> Vec<P<'db, Diagnostic<'db>>> {
        let Some(state) = self.state.get() else {
            return Vec::new();
        };
        let mut all = std::mem::take(&mut state.retired.lock().unwrap().cross_file_diagnostics);
        for slot in &state.checkers {
            slot.lock().unwrap().visit(|c| all.extend(c.take_cross_file_diagnostics()));
        }
        all
    }

    pub(crate) fn note_collected(&self, file: P<'db, SourceFile<'db>>) {
        if let Some(state) = self.state.get()
            && let Some(&i) = state.file_indices.get(&file)
        {
            // Release: no import after this point can change the file's collected diagnostics.
            state.collected[i].store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// tsrs-only: `file`'s index in the program and whether a pass has collected its diagnostics, once the checkers
    /// exist.
    pub(crate) fn diagnostics_slot(&self, file: P<'db, SourceFile<'db>>) -> Option<(usize, bool)> {
        let state = self.state.get()?;
        let i = *state.file_indices.get(&file)?;
        // Acquire: see the store in `note_collected`.
        Some((i, state.collected[i].load(std::sync::atomic::Ordering::Acquire)))
    }

    // checkerpool.go:476
    // forEachCheckerGroupDo runs one task per checker in parallel. Each task iterates the provided files,
    // processing only those assigned to its checker. Within each checker's set, files are visited in their original
    // order (`visit_order`), except that the type-check pass with stealing starts each checker on its heavy files
    // (heavy_files_first). Fast mode removes selected order dependencies, but TypeScript's own history-dependent
    // cases remain (notes/open-history-dependence.md). Program order preserves Go's history in the default mode.
    pub(crate) fn for_each_checker_group_do(
        &self,
        ctx: &Context,
        files: &[P<'db, SourceFile<'db>>],
        single_threaded: bool,
        cb: impl Fn(&mut PooledChecker<'db, 'db>, usize, P<'db, SourceFile<'db>>) + Sync,
    ) {
        self.for_each_checker_group_do_inner(ctx, files, single_threaded, FilePass::Retained(&cb));
    }

    pub(crate) fn for_each_checker_group_do_ex(
        &self,
        ctx: &Context,
        files: &[P<'db, SourceFile<'db>>],
        single_threaded: bool,
        pass: CheckerPass,
        cb: impl Fn(&mut PooledChecker<'db, '_>, usize, P<'db, SourceFile<'db>>) + Sync,
    ) {
        self.for_each_checker_group_do_inner(
            ctx,
            files,
            single_threaded,
            FilePass::Scoped(pass, &cb),
        );
    }

    // Share the scheduling body across callbacks; dispatch happens once per file, outside the checker walk.
    fn for_each_checker_group_do_inner(
        &self,
        ctx: &Context,
        files: &[P<'db, SourceFile<'db>>],
        single_threaded: bool,
        pass: FilePass<'_, 'db>,
    ) {
        if ctx.is_canceled() {
            return;
        }
        let program = &*self.program.upgrade().expect("checker pool outlived program");
        program.bind_source_files_ctx(ctx);
        if ctx.is_canceled() {
            return;
        }
        let state = self.init_workers(match pass {
            FilePass::Scoped(CheckerPass::Query, _) => InitialPass::Query(files.first().copied()),
            _ => InitialPass::Assigned,
        });
        let assignment = self.assignment(state);
        let n = state.checkers.len();
        let allow_steal = matches!(pass, FilePass::Scoped(CheckerPass::Semantic, _));
        let file_times = file_times_path().is_some();
        let cost_cache = checker_cost_cache_path().is_some() && n > 1;
        // Each checker's positions in `files`, in the order of `files` (visit_order).
        let index_of: Vec<Option<usize>> =
            files.iter().map(|f| state.file_indices.get(f).copied()).collect();
        let mut positions: Vec<Vec<u32>> = vec![Vec::new(); n];
        for i in visit_order(files.len()) {
            // Owners change only inside a work group (stealing); this pass starts after the last one joined.
            if let Some(owner) = index_of[i]
                .map(|fi| assignment.owners[fi].load(std::sync::atomic::Ordering::Relaxed) as usize)
            {
                positions[owner].push(i as u32);
            }
        }
        // Go queues one goroutine per checker group (cheap); here each group is an OS thread, so spawn threads only for
        // the checkers that own at least one of `files`. A one-file call (incremental emit of one affected file) then
        // runs on the calling thread instead of creating `checkers.len()` threads per file.
        let active: Vec<usize> = (0..n).filter(|&c| !positions[c].is_empty()).collect();
        let single = single_threaded || self.single_threaded || active.len() <= 1;
        // tsrs-only: files stay with the checker an explicit assignment (ProgramFactories.AssignCheckers) gives them,
        // and in a program made without work stealing (`ProgramOptions::work_stealing`).
        let steal = allow_steal
            && !single
            && stealing_enabled()
            && self.associations.is_none()
            && program.work_stealing;
        // Like the module affinity (affinity.rs `applies`; steal_sticky).
        let sticky = steal && crate::affinity::applies(n, files.len()) && steal_sticky();
        let max_thieves = max_thieves_per_queue(n);
        let file_weight = |i: u32| {
            index_of[i as usize]
                .map_or(1, |fi| assignment.weights.get(fi).copied().unwrap_or(1).max(0) as u64)
        };
        let touched = |i: u32| {
            index_of.get(i as usize).copied().flatten().is_some_and(|fi| {
                // Relaxed: set by earlier passes and queries, which this pass's caller saw end; a stale read only lets
                // a file be stolen or split.
                assignment.touched[fi].load(std::sync::atomic::Ordering::Relaxed)
            })
        };
        // Positions from `files.len()` on are the queued pieces of split files (`piece_items`).
        let split = if steal && splitcheck::split_config().enabled {
            plan_splits(program, files, &mut positions, &active, file_weight, touched)
        } else {
            SplitPlan::default()
        };
        let weight = |i: u32| match split.item_weight(files.len(), i) {
            Some(w) => w,
            None => file_weight(i),
        };
        // Per queue: how many positions at its front thieves leave to the owner (the deep files).
        let mut pinned = vec![0usize; n];
        if steal {
            // Each owner starts with the files that could be the pass's tail (heavy_files_first).
            let total: u64 = positions.iter().flatten().map(|&i| weight(i)).sum();
            let threshold = total / (active.len() as u64 * heavy_share_divisor());
            for position in &mut positions {
                heavy_files_first(position, threshold, weight);
            }
            if !assignment.deep.is_empty() {
                // Before them, its deep files (deep_files), which thieves leave to it, up to half an average share.
                let mut deep_file = vec![false; assignment.owners.len()];
                for &fi in &assignment.deep {
                    deep_file[fi as usize] = true;
                }
                let is_deep = |i: u32| {
                    (i as usize) < files.len()
                        && index_of[i as usize].is_some_and(|fi| deep_file[fi])
                };
                let limit = total / (active.len() as u64 * 2);
                for (p, pinned) in positions.iter_mut().zip(&mut pinned) {
                    let (deep, rest): (Vec<u32>, Vec<u32>) = p.iter().partition(|&&i| is_deep(i));
                    let mut sum = 0;
                    *pinned = deep
                        .iter()
                        .take_while(|&&i| {
                            sum += weight(i);
                            sum <= limit
                        })
                        .count();
                    *p = deep;
                    p.extend(rest);
                }
            }
            if after_checker.is_some() && split_ctx.is_some() {
                // In check-then-lint passes, keep files that skip type checking pinned to their owner so one fast
                // thread cannot steal nearly-free check callbacks and end up running `after_checker` (lint rules) for
                // them alone.
                let is_skipped = |i: u32| {
                    (i as usize) < files.len()
                        && self.program.skip_type_checking(files[i as usize], false)
                };
                for (p, pinned) in positions.iter_mut().zip(&mut pinned) {
                    let tail = p.split_off(*pinned);
                    let (skipped, rest): (Vec<u32>, Vec<u32>) =
                        tail.into_iter().partition(|&i| is_skipped(i));
                    *pinned += skipped.len();
                    p.extend(skipped);
                    p.extend(rest);
                }
            }
            if state.recycle && leaves_first() {
                // Preserve the file order used for checker recycling. A leaf
                // loses only its registration after checking. Its tree still
                // borrows the same graph as every other source file.
                let is_leaf =
                    |i: u32| (i as usize) < files.len() && files[i as usize].is_check_leaf();
                for (p, &pinned) in positions.iter_mut().zip(&pinned) {
                    let heavy =
                        pinned + p[pinned..].iter().take_while(|&&i| weight(i) > threshold).count();
                    let (leaves, rest): (Vec<u32>, Vec<u32>) =
                        p[heavy..].iter().partition(|&&i| is_leaf(i));
                    p.truncate(heavy);
                    p.extend(leaves);
                    p.extend(rest);
                }
            }
            pin_touched(&positions, &mut pinned, touched);
        }
        // TSRS_FILE_TIMES: the queue each position starts in, and the pass's start.
        let mut queue_of: Vec<u32> = Vec::new();
        if file_times {
            queue_of = vec![0; files.len() + split.piece_items.len()];
            for (q, p) in positions.iter().enumerate() {
                for &i in p {
                    queue_of[i as usize] = q as u32;
                }
            }
        }
        let pass_start = std::time::Instant::now();
        let record_time = |file, checker, i: u32, start: std::time::Instant, cpu_start: f64| {
            state.file_times.lock().unwrap().push(FileTime {
                file,
                checker,
                seconds: start.elapsed().as_secs_f64(),
                cpu: thread_cpu_seconds() - cpu_start,
                start: start.duration_since(pass_start).as_secs_f64(),
                queue: queue_of[i as usize] as usize,
                weight: weight(i),
            });
        };
        let queues: Vec<FileQueue> = positions
            .into_iter()
            .zip(pinned)
            .map(|(p, pinned)| FileQueue::new(p, pinned, weight))
            .collect();
        // `--maxMemory`: each checker's estimated reclaimable bytes after its last file, to retire the largest.
        let checker_sizes: Vec<std::sync::atomic::AtomicUsize> =
            std::iter::repeat_with(|| std::sync::atomic::AtomicUsize::new(0)).take(n).collect();
        // TSRS_MEM_SPLIT: the type-check pass reports once every checker is done and before any thread exits.
        let mem_split = (allow_steal && tsrs_core::memsplit::program_reports())
            .then(|| std::sync::Barrier::new(if single { 1 } else { active.len() }));
        let run = |checker_idx: usize| {
            let mut file_cpu: Vec<(P<'db, SourceFile<'db>>, f64)> = Vec::new();
            let mut guard = state.checkers[checker_idx].lock().unwrap();
            // Without `--maxMemory` the checker becomes a fork of the seed now, waiting for it; with it, at its first
            // file boundary after the freeze (`switch_to_fork` below), so that the pool does not wait for the seed.
            if allow_steal && state.shared_graph && !state.recycle {
                let guard = guard.retained_mut();
                let _region = guard.enter();
                state.seed.as_ref().expect("shared checker pool").fork_into(&mut guard.checker);
            }
            let recycle = allow_steal && state.recycle;
            let (mut slot, mut last_victim) = (usize::MAX, usize::MAX);
            let mut run_batch = |batch: Batch<'_, 'db, '_>| {
                let Batch { checker, action, region } = batch;
                let _overlay = crate::sharedgraph::enter_checker(checker);
                while let Some((i, from_other)) = queues_next(
                    &queues,
                    checker_idx,
                    steal,
                    max_thieves,
                    &mut slot,
                    sticky.then_some(&mut last_victim),
                ) {
                    if ctx.is_canceled() {
                        break;
                    }
                    if let Some(&(s, k, _)) =
                        i.checked_sub(files.len()).map(|p| &split.piece_items[p])
                    {
                        let piece_start = file_times.then(std::time::Instant::now);
                        let cpu_start = if file_times { thread_cpu_seconds() } else { 0.0 };
                        split.files[s].run_queued_piece(checker, ctx, k);
                        if let Some(piece_start) = piece_start {
                            record_time(
                                split.files[s].file,
                                checker_idx,
                                i as u32,
                                piece_start,
                                cpu_start,
                            );
                        }
                        continue;
                    }
                    let file = files[i];
                    if from_other {
                        // Later passes over this file go to the checker that checked it.
                        if let Some(fi) = index_of[i] {
                            // Read only by later passes, after the work group joined.
                            assignment.owners[fi]
                                .store(checker_idx as u32, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    let file_start = file_times.then(std::time::Instant::now);
                    let cpu_start =
                        if cost_cache || file_times { thread_cpu_seconds() } else { 0.0 };
                    let split_file = split.split_of.get(&(i as u32)).map(|&s| &split.files[s]);
                    if let Some(split_file) = split_file {
                        split_file.run_owner(checker, ctx);
                        // A checker cancelled while it checked a piece must not check the file's rest (its diagnostics
                        // query would panic, as the next file's would: Go's loop stops before it).
                        if ctx.is_canceled() {
                            break;
                        }
                    }
                    action(checker, i, file);
                    if let Some(fi) = index_of[i] {
                        assignment.touch(fi);
                    }
                    if ctx.is_canceled() {
                        break;
                    }
                    if let Some(split_file) = split_file.filter(|f| f.is_shadow()) {
                        let whole = checker.file_diagnostics_so_far(file);
                        split_file.shadow_compare(&whole);
                    }
                    if let Some(file_start) = file_start {
                        record_time(file, checker_idx, i as u32, file_start, cpu_start);
                    }
                    if cost_cache {
                        file_cpu.push((file, thread_cpu_seconds() - cpu_start));
                    }
                    if recycle && checker.relation_cache_entries() > relation_cache_limit() {
                        checker.clear_relation_caches();
                    }
                    let reclaimable = if recycle {
                        let records = region.map_or_else(
                            || checker.db.local_records().allocated_bytes(),
                            tsrs_core::arena::Region::allocated_bytes,
                        );
                        let bytes = records.saturating_add(checker.link_storage_bytes());
                        // Read by the other checker threads only to pick the largest; a stale value picks another one.
                        checker_sizes[checker_idx]
                            .store(bytes, std::sync::atomic::Ordering::Relaxed);
                        bytes
                    } else {
                        0
                    };
                    let switch_to_fork = recycle
                        && state.shared_graph
                        && !checker.is_fork
                        && state.seed.as_ref().is_some_and(|seed| seed.ready());
                    if switch_to_fork {
                        return true;
                    }
                    if recycle
                        && reclaimable >= retire_min()
                        && tsrs_core::memsplit::process_memory() > max_memory()
                        // Relaxed: see the store above.
                        && checker_sizes.iter().all(|s| {
                            s.load(std::sync::atomic::Ordering::Relaxed) <= reclaimable
                        })
                        && queues.iter().any(|q| q.remaining() > 0)
                    {
                        return true;
                    }
                }
                false
            };
            if matches!(pass, FilePass::Scoped(..)) {
                guard.activate(program);
            }
            if let FilePass::Scoped(kind, action) = pass
                && let Worker::Scoped(local) = &mut *guard
                && (kind == CheckerPass::Query
                    || (program.scoped_build_checkers()
                        && (!program.options().no_emit.is_true()
                            || program.options().get_emit_declarations())))
            {
                // Signature generation and emit may need the preceding pass's type decisions.
                // Each project keeps its private worker until those passes finish.
                let again =
                    local.with(|checker| run_batch(Batch { checker, action, region: None }));
                debug_assert!(!again);
            } else if let FilePass::Scoped(_, action) = pass
                && !matches!(*guard, Worker::Retained(_))
            {
                let mut replacement = false;
                loop {
                    let again = guard.run_batch(program, state, replacement, |checker| {
                        run_batch(Batch { checker, action, region: None })
                    });
                    // Relaxed: this only removes the batch from the size estimates above.
                    checker_sizes[checker_idx].store(0, std::sync::atomic::Ordering::Relaxed);
                    if !again {
                        break;
                    }
                    // A retirement under memory pressure starts a new logical checker.
                    replacement = true;
                }
            } else {
                let guard = guard.ensure_retained(program, state);
                let action: &FileAction<'_, 'db, 'db> = match pass {
                    FilePass::Scoped(_, action) => action,
                    FilePass::Retained(action) => action,
                };
                loop {
                    let again = {
                        let _scope = guard.enter();
                        let SlotChecker { checker, region, .. } = &mut *guard;
                        run_batch(Batch { checker, action, region: region.as_ref() })
                    };
                    if !again {
                        break;
                    }
                    self.retire_checker(state, guard);
                }
            }
            if cost_cache {
                state.file_cpu.lock().unwrap().extend(file_cpu);
            }
            if let Some(barrier) = &mem_split {
                drop(guard);
                tsrs_core::memsplit::note_own_stack();
                if barrier.wait().is_leader() {
                    tsrs_core::memsplit::report("check end");
                    if tsrs_core::memsplit::purge_after_check() {
                        tsrs_core::memsplit::heap_collect(true);
                        tsrs_core::memsplit::report("check end, after mi_collect(true)");
                    }
                }
                barrier.wait();
            }
        };
        let check = || run_work_group(single, active.len(), |k| run(active[k]));
        if allow_steal && let Some(seed) = &state.seed {
            seed.run(program, &assignment.weights, state.recycle, check);
        } else {
            check();
        }
        if allow_steal && state.recycle && program.options().diagnostics_enabled() {
            tsrs_core::phases::count(
                true,
                "Checkers: retired",
                state.retired.lock().unwrap().count as u64,
            );
        }
        splitcheck::SplitFile::report_stats(&split.files);
    }
}

impl<'db> CheckerPoolImpl<'db> {
    // Replaces the checker in `slot` by a fresh one in a new region and frees the old checker and its region, keeping
    // its global diagnostics and counters (`RetiredCheckers`). Called between two files of the type-check pass: the
    // diagnostics of the files the old checker checked have been collected, and no later pass runs a checker over
    // them (the CLI's `--noEmit` check, as for leaf freeing).
    fn retire_checker(&self, state: &PoolWorkers<'db>, slot: &mut SlotChecker<'db>) {
        let mut old = std::mem::replace(
            slot,
            SlotChecker::new_replacement(
                &self.program.upgrade().expect("checker pool outlived program"),
                state.seed.as_deref(),
            ),
        );
        {
            let _scope = old.enter();
            let _overlay = crate::sharedgraph::enter_checker(&old.checker);
            state.collect_checker(&mut old.checker, true, old.initial);
            if crate::sharedgraph::debug_regions()
                && let Some(region) = &old.region
            {
                region.retire_on_free();
                let chunks: Vec<String> =
                    region.chunks().iter().map(|&(s, n)| format!("{s:x}+{n:x}")).collect();
                eprintln!(
                    "dbg-retire thread={} fork={} types={} chunks={}",
                    std::thread::current().name().unwrap_or("?"),
                    old.checker.is_fork,
                    old.checker.type_count,
                    chunks.join(",")
                );
            }
            drop(old.checker);
        }
        drop(old.region);
    }

    /// tsrs-only: replaces the checkers of `files` by fresh ones, without what the old ones reported, and those that
    /// checked pieces of split files. The next pass can steal and split the files of a fresh checker again.
    pub(crate) fn renew_checkers(&self, files: &[P<SourceFile>]) {
        let Some(state) = self.state.get() else { return };
        let mut slots: Vec<usize> =
            files.iter().map(|file| state.owner_at(state.file_indices[file])).collect();
        // Relaxed: the passes that write these have joined.
        slots.extend((0..state.checkers.len()).filter(|&slot| {
            state.checked_pieces[slot].swap(false, std::sync::atomic::Ordering::Relaxed)
        }));
        slots.sort_unstable();
        slots.dedup();
        for (i, touched) in state.touched.iter().enumerate() {
            if slots.binary_search(&state.owner_at(i)).is_ok() {
                // Relaxed: read by the next pass, which starts after this.
                touched.store(false, std::sync::atomic::Ordering::Relaxed);
            }
        }
        run_work_group(self.single_threaded, slots.len(), |i| {
            let mut slot = state.checkers[slots[i]].0.lock().unwrap();
            let in_region = slot.region.is_some();
            let old = std::mem::replace(&mut *slot, SlotChecker::new(self.program, in_region));
            let scope = old.enter();
            drop(old.checker);
            drop(scope);
            drop(old.region);
        });
    }
}

impl<'db> PoolWorkers<'db> {
    fn collect_checker(
        &self,
        checker: &mut Checker<'db, '_>,
        retired: bool,
        initial: InitialCounts,
    ) {
        checker.census_collect();
        let globals = checker.get_global_diagnostics();
        let cross_file = checker.take_cross_file_diagnostics();
        let mut totals = self.retired.lock().unwrap();
        totals.count += usize::from(retired);
        totals.global_diagnostics.extend(globals);
        totals.cross_file_diagnostics.extend(cross_file);
        totals.stats.add(checker, initial);
    }
}

impl PoolState {
    // The checker that ran program file `i` (the static assignment unless the file was stolen).
    fn owner_at(&self, i: usize) -> usize {
        // Written by stealing inside a work group, read after it joined.
        self.owners[i].load(std::sync::atomic::Ordering::Relaxed) as usize
    }

    // Program file `i`'s checker (`owner_at`) has done work on it (see `touched`).
    fn touch(&self, i: usize) {
        // Relaxed: read at the start of a later pass (`pin_touched`), after this work joined or returned.
        self.touched[i].store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

// tsrs-only: a file its checker has already done work on stays with that checker. Go checks every file on the checker
// its assignment gives it, so a query, emit or declaration diagnostics there come before that checker checks the file.
// A thief would check the file on a checker that has not seen that work: with the `typesfirst` check order
// bigintArbirtraryIdentifier's pre- and post-emit programs then reported 17 and 16 diagnostics, and checking after
// emit moved checkOrderEmitBeforeCheck's TS2615 to where a fresh checker reports it (notes/typescript-7.1-nightly-ports.md,
// entry 190). Each queue's positions up to its last touched file are therefore its owner's (`FileQueue::pinned`); the
// queue keeps its order, and thieves take only from after them. The command line checks before anything else asks a
// checker about a file, so nothing is pinned there.
pub fn pin_touched(positions: &[Vec<u32>], pinned: &mut [usize], touched: impl Fn(u32) -> bool) {
    for (p, pinned) in positions.iter().zip(pinned) {
        if let Some(last) = p.iter().rposition(|&i| touched(i)) {
            *pinned = (*pinned).max(last + 1);
        }
    }
}

// tsrs-only: dynamic scheduling (notes/perf-checker-stealing.md, after tsrslint's scheduler). Each checker runs the files
// assigned to it from the front of its queue; a checker that runs out takes not-yet-started files from the back of the
// queue with the most work left. This can vary assignment and visit order between runs; the known upstream
// history-dependent cases can then vary diagnostics (notes/open-history-dependence.md), and the
// --extendedDiagnostics counters can vary too. Off under Go's check history and when an assignment is named
// (`--checkerAssignment` / TSRS_CHECKER_ASSIGNMENT fixes placement and visit order for the oracles and harnesses).
fn stealing_enabled() -> bool {
    let named = CLI_CHECKER_ASSIGNMENT.get().is_some()
        || std::env::var("TSRS_CHECKER_ASSIGNMENT").is_ok_and(|v| !v.is_empty());
    !named && !tsrs_core::compat::go_compatible_history()
}

// A file heavier than 1/HEAVY_SHARE_DIVISOR of an average checker's share of a pass is "heavy": a single such file
// started late can be the pass's tail, so its owner starts with it (heavy_files_first). The divisor was 100
// (notes/perf-checker-64.md); it is 200 because vscode's costliest file (0.30 s, but 15k nodes, so a static weight
// that ranks it 199th of 9,399 files) was heavy only from 24 checkers on, and at 13-18 checkers whether it started
// early was luck: the check phase took 0.67 s at 16 checkers and 0.92 s at 17 on an 18-core Mac. At 1/200 it is heavy
// from 11 checkers; the heavy set is 1.3% of vscode's files at 8 checkers and 6% at 16, so the rest keeps the locality
// of program order (notes/perf-heavy-first-threshold.md: CPU per instruction unchanged, where a divisor of 300 or more
// costs 1-3%). TSRS_HEAVY_SHARE_DIVISOR=<n> overrides it for experiments.
const HEAVY_SHARE_DIVISOR: u64 = 200;

fn heavy_share_divisor() -> u64 {
    static VALUE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *VALUE.get_or_init(|| {
        std::env::var("TSRS_HEAVY_SHARE_DIVISOR")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&d| d > 0)
            .unwrap_or(HEAVY_SHARE_DIVISOR)
    })
}

// tsrs-only (notes/perf-checker-64.md): moves the heavy files (weight above `threshold`) of one checker's queue to its
// front, heaviest first; the other files keep their order. Stealing cannot split a file, so with many checkers the pass
// ends when the checker that holds the costliest file finishes it; started first, that file overlaps the other
// checkers' work instead of following it. Only the heavy files move: visiting the rest in program order keeps the
// locality of the checker's caches (sorting a whole queue by weight costs 5-8% more CPU per instruction) and keeps the
// thieves' end of the queue (the back) as it was. On vscode at 32 and 64 checkers the check phase went from 0.65 s
// to 0.50 s, with no change at 8 and 16 (at 1/100; notes/perf-heavy-first-threshold.md has the 1/200 curve).
pub fn heavy_files_first(positions: &mut Vec<u32>, threshold: u64, weight: impl Fn(u32) -> u64) {
    let (mut heavy, light): (Vec<u32>, Vec<u32>) =
        positions.iter().partition(|&&i| weight(i) > threshold);
    if heavy.is_empty() {
        return;
    }
    heavy.sort_by_key(|&i| std::cmp::Reverse(weight(i)));
    heavy.extend(light);
    *positions = heavy;
}

// The split files of one pass (splitcheck.rs) and their queued pieces.
#[derive(Default)]
struct SplitPlan<'db> {
    files: Vec<splitcheck::SplitFile<'db>>,
    // Position in `files` of each split file's own item -> index in `files` above.
    split_of: FxHashMap<u32, usize>,
    // The weight of each split file's own item: its first piece.
    owner_weights: Vec<u64>,
    // (split file, piece, weight) of each queued piece; queue position `files.len() + j` is piece item `j`.
    piece_items: Vec<(usize, usize, u64)>,
}

impl SplitPlan<'_> {
    fn item_weight(&self, file_count: usize, i: u32) -> Option<u64> {
        if let Some(j) = (i as usize).checked_sub(file_count) {
            return Some(self.piece_items[j].2);
        }
        self.split_of.get(&i).map(|&s| self.owner_weights[s])
    }
}

// Chooses the declaration files to check in pieces and queues each piece at another checker. A checked declaration
// file that weighs at least `min_share_percent` of an average checker's share is cut into pieces of about 1/divisor of
// a share (with `force:<k>`, every checked declaration file into k pieces); a file that would be one piece is not
// split, nor is a file its checker has done work on (`touched`, pin_touched). Each queued piece goes to the active
// checker, other than the file's owner, with the least work in heavy items so far, so the pieces start at once on
// different checkers.
fn plan_splits<'db>(
    program: &Program<'db>,
    files: &[P<'db, SourceFile<'db>>],
    positions: &mut [Vec<u32>],
    active: &[usize],
    weight: impl Fn(u32) -> u64,
    touched: impl Fn(u32) -> bool,
) -> SplitPlan<'db> {
    let config = splitcheck::split_config();
    let mut plan = SplitPlan::default();
    if active.len() < 2 {
        return plan;
    }
    let total: u64 = positions.iter().flatten().map(|&i| weight(i)).sum();
    let share = total / active.len() as u64;
    let piece_size = (share / config.divisor).max(1);
    let mut decl_counts: FxHashMap<P<SourceFile>, u32> = FxHashMap::default();
    for &owner in active {
        for &i in &positions[owner] {
            let file = files[i as usize];
            if file.is_declaration_file() {
                *decl_counts.entry(file).or_default() += 1;
            }
        }
    }
    let mut owners: Vec<usize> = Vec::new();
    for &owner in active {
        for &i in &positions[owner] {
            let (file, w) = (files[i as usize], weight(i));
            // A default library file's cost is about its weight (lib.dom.d.ts: 2.7% of webpack's weight, 3% of its
            // CPU), unlike a generated declaration file's (the MCP file: 4x), so it is split only when it is most of a
            // share (`splitcheck::LIB_MIN_SHARE_PERCENT`): at 16 checkers on webpack lib.dom.d.ts is half a share and
            // splitting it cost 3-4% of wall time (pieces re-touch the library types); at 32 checkers on webpack and
            // next-packages-next it is about a whole share, and not splitting it made it the tail (README bench
            // 92c3149 against afb54cb: +13% and +21% wall).
            let min_share = if program.is_source_file_default_library(file.path()) {
                config.min_share_percent.max(splitcheck::LIB_MIN_SHARE_PERCENT)
            } else {
                config.min_share_percent
            };
            if !file.is_declaration_file()
                || w == 0
                || decl_counts.get(&file).copied().unwrap_or(0) > 1
                || (config.force.is_none() && w * 100 < share * min_share)
                || touched(i)
            {
                continue;
            }
            let count = config.force.unwrap_or(w.div_ceil(piece_size) as usize).min(active.len());
            let pieces = splitcheck::statement_pieces(file, count);
            if pieces.is_empty() {
                continue;
            }
            let lengths: Vec<u64> = pieces
                .iter()
                .map(|r| {
                    file.statements.nodes()[r.clone()]
                        .iter()
                        .map(|s| u64::from(s.loc().len().unwrap_or(0).max(1)))
                        .sum()
                })
                .collect();
            let length: u64 = lengths.iter().sum();
            let piece_weights: Vec<u64> =
                lengths.iter().map(|&l| (w * l / length.max(1)).max(1)).collect();
            let s = plan.files.len();
            let split_file = splitcheck::SplitFile::new(file, pieces, config.shadow);
            plan.piece_items
                .extend(split_file.queued_pieces().into_iter().map(|k| (s, k, piece_weights[k])));
            plan.owner_weights.push(piece_weights[0]);
            plan.split_of.insert(i, s);
            plan.files.push(split_file);
            owners.push(owner);
        }
    }
    if plan.files.is_empty() {
        return plan;
    }
    let threshold = total / (active.len() as u64 * heavy_share_divisor());
    let item_weight =
        |i: u32| plan.split_of.get(&i).map_or_else(|| weight(i), |&s| plan.owner_weights[s]);
    let mut load: Vec<u64> = positions
        .iter()
        .map(|p| p.iter().map(|&i| item_weight(i)).filter(|&w| w > threshold).sum())
        .collect();
    let mut order: Vec<usize> = (0..plan.piece_items.len()).collect();
    order.sort_by_key(|&j| std::cmp::Reverse(plan.piece_items[j].2));
    for j in order {
        let (s, _, w) = plan.piece_items[j];
        let target = active
            .iter()
            .copied()
            .filter(|&c| c != owners[s])
            .min_by_key(|&c| (load[c], c))
            .unwrap();
        load[target] += w;
        positions[target].push((files.len() + j) as u32);
    }
    plan
}

// One checker's positions in the files of a group pass, in visiting order. The owner takes from the front, other
// checkers from the back. `range` packs the next front position (low 32 bits) and the back end (high 32 bits,
// exclusive); `prefix[k]` is the weight of `positions[..k]`, the estimate of the work left.
pub struct FileQueue {
    positions: Vec<u32>,
    prefix: Vec<u64>,
    // positions[..pinned] are the owner's: thieves do not take them.
    pinned: u32,
    range: std::sync::atomic::AtomicU64,
    // A bit per checker (index below 64) that steals from this queue now (max_thieves_per_queue).
    thieves: std::sync::atomic::AtomicU64,
}

const QUEUE_LOW: u64 = u32::MAX as u64;

impl FileQueue {
    // The first `pinned` positions are the owner's alone.
    pub fn new(positions: Vec<u32>, pinned: usize, weight: impl Fn(u32) -> u64) -> FileQueue {
        debug_assert!(pinned <= positions.len());
        let mut prefix = Vec::with_capacity(positions.len() + 1);
        let mut sum = 0;
        prefix.push(0);
        prefix.extend(positions.iter().map(|&i| {
            sum += weight(i);
            sum
        }));
        let len = positions.len() as u64;
        FileQueue {
            positions,
            prefix,
            pinned: pinned as u32,
            range: std::sync::atomic::AtomicU64::new(len << 32),
            thieves: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn remaining(&self) -> u64 {
        self.left(0)
    }

    // The work left that a thief may take: `remaining` without the pinned positions.
    fn stealable(&self) -> u64 {
        self.left(self.pinned as usize)
    }

    fn left(&self, floor: usize) -> u64 {
        // A heuristic read: a stale value only picks a different victim.
        let r = self.range.load(std::sync::atomic::Ordering::Relaxed);
        let (front, back) = (((r & QUEUE_LOW) as usize).max(floor), (r >> 32) as usize);
        if front < back { self.prefix[back] - self.prefix[front] } else { 0 }
    }

    // Whether checker `me` may take from this queue as a thief: it is one of its thieves, or the queue has fewer than
    // `max` (0: no limit). Checkers from index 64 on are not counted.
    fn admits(&self, me: usize, max: u32) -> bool {
        if max == 0 || me >= 64 {
            return true;
        }
        // A heuristic read: `admit` decides.
        let bits = self.thieves.load(std::sync::atomic::Ordering::Relaxed);
        bits & (1 << me) != 0 || bits.count_ones() < max
    }

    // Records `me` as one of this queue's thieves, unless it has `max` others already (then false).
    fn admit(&self, me: usize, max: u32) -> bool {
        if max == 0 || me >= 64 {
            return true;
        }
        // The exchange below decides; this read only seeds it.
        let mut bits = self.thieves.load(std::sync::atomic::Ordering::Relaxed);
        loop {
            if bits & (1 << me) != 0 {
                return true;
            }
            if bits.count_ones() >= max {
                return false;
            }
            match self.thieves.compare_exchange_weak(
                bits,
                bits | (1 << me),
                // The exchange only counts thieves; nothing else is published through it.
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(current) => bits = current,
            }
        }
    }

    // Checker `me` no longer steals from this queue.
    fn release(&self, me: usize) {
        if me < 64 {
            // As in `admit`: only counts thieves.
            self.thieves.fetch_and(!(1 << me), std::sync::atomic::Ordering::Relaxed);
        }
    }

    // The owner takes from the front; a thief from the back, down to the pinned positions.
    fn take(&self, front: bool) -> Option<usize> {
        // The compare-exchange on `range` alone decides who gets a position; nothing else is published through it.
        // As above: the exchange only claims the position.
        let r = self
            .range
            .try_update(
                std::sync::atomic::Ordering::Relaxed, // Only claims the position; publishes no data.
                std::sync::atomic::Ordering::Relaxed, // A failed claim only retries the range value.
                |r| {
                    let floor = if front {
                        r & QUEUE_LOW
                    } else {
                        (r & QUEUE_LOW).max(u64::from(self.pinned))
                    };
                    (floor < (r >> 32)).then(|| if front { r + 1 } else { r - (1 << 32) })
                },
            )
            .ok()?;
        let pos = if front { r & QUEUE_LOW } else { (r >> 32) - 1 };
        Some(self.positions[pos as usize] as usize)
    }
}

// tsrs-only (notes/perf-clustered-assignment.md): a thief keeps taking from the queue it took from last while that
// queue has at least half the work of the fullest one. The back of a queue is one directory region, whose files share
// modules with each other; re-picking the fullest queue for every file mixes regions on the thief, and each file
// stolen from a new region brings its modules onto the thief. With the module affinity it lowered checker CPU on every
// app project at 16 and 32 checkers, where the affinity alone had cost cal-diy 1.3-2.2%; below 16 checkers it is off
// (at 4 it cost mikro-orm 3.7% of wall time). `TSRS_STEAL_STICKY=0` turns it off.
fn steal_sticky() -> bool {
    static VALUE: OnceLock<bool> = OnceLock::new();
    *VALUE.get_or_init(|| !std::env::var("TSRS_STEAL_STICKY").is_ok_and(|v| v == "0" || v == "off"))
}

// tsrs-only (notes/perf-icount-assign.md): from 8 to 15 checkers, at most a quarter of the checkers steal from any one
// queue at a time. A thief checks a stolen file without the types its owner built for the file's neighbourhood, and the
// first stolen file of a region pays for building them, once per thief. When every idle thief converges on the last
// queues with work, each pays for the same region: on t3code-server at 8 checkers five thieves each took one file of
// one test directory near the end of the pass and each spent ~8 G instructions on it (0.01-0.05 G on its owner), 119 G
// against 75 G without stealing. With two thieves per queue at a time at 8 checkers: t3code-server 95 G (check time
// -4%), mui-docs 92 G against 92-98 G (-6%), cal-diy and the large private monorepo -0.3% to -0.6%, vscode and
// supabase-studio unchanged. One thief at a time saves more (t3code-server 86 G, cal-diy -4%) but cost vscode 2% of
// check time at 9 and 12 checkers. From 16 checkers on the sticky thief applies (steal_sticky) and this limit was not
// measured. TSRS_STEAL_MAX_THIEVES=<m> sets the limit at every checker count, `0` for none.
const THIEF_LIMIT_CHECKERS: std::ops::Range<usize> = 8..crate::affinity::MIN_CHECKERS;
const CHECKERS_PER_THIEF: usize = 4;

fn max_thieves_per_queue(checker_count: usize) -> u32 {
    static VALUE: OnceLock<Option<u32>> = OnceLock::new();
    let configured =
        *VALUE.get_or_init(|| std::env::var("TSRS_STEAL_MAX_THIEVES").ok()?.parse().ok());
    configured.unwrap_or(if THIEF_LIMIT_CHECKERS.contains(&checker_count) {
        (checker_count / CHECKERS_PER_THIEF) as u32
    } else {
        0
    })
}

// The next position for checker `me` and whether it came from another checker's queue. A thief takes only from queues
// that admit it (`max_thieves`, max_thieves_per_queue); `slot` is the queue it steals from now (usize::MAX for none),
// whose place it gives up when it moves to another. With `last_victim` (the queue `me` last took from, usize::MAX for
// none) a thief keeps its victim (steal_sticky).
pub fn queues_next(
    queues: &[FileQueue],
    me: usize,
    steal: bool,
    max_thieves: u32,
    slot: &mut usize,
    mut last_victim: Option<&mut usize>,
) -> Option<(usize, bool)> {
    if let Some(i) = queues[me].take(true) {
        return Some((i, false));
    }
    if !steal {
        return None;
    }
    loop {
        if queues.iter().all(|q| q.stealable() == 0) {
            // Queues whose remaining files weigh 0 (unchecked declaration files) are still drained by their owners.
            return queues
                .iter()
                .enumerate()
                .find_map(|(c, q)| if c == me { None } else { q.take(false).map(|i| (i, true)) });
        }
        let (mut victim, left) = queues
            .iter()
            .enumerate()
            .filter(|&(c, q)| c != me && q.admits(me, max_thieves))
            .map(|(c, q)| (c, q.stealable()))
            .max_by_key(|&(c, left)| (left, std::cmp::Reverse(c)))?;
        if left == 0 {
            // The queues with work left have their thieves; their owners finish them.
            if *slot != usize::MAX {
                queues[*slot].release(me);
            }
            return None;
        }
        if let Some(last) = last_victim.as_deref_mut() {
            if *last != usize::MAX
                && queues[*last].admits(me, max_thieves)
                && queues[*last].stealable() * 2 >= left
            {
                victim = *last;
            }
            *last = victim;
        }
        if victim != *slot {
            if !queues[victim].admit(me, max_thieves) {
                continue;
            }
            if *slot != usize::MAX {
                queues[*slot].release(me);
            }
            *slot = victim;
        }
        if let Some(i) = queues[victim].take(false) {
            return Some((i, true));
        }
    }
}

impl<'db> CheckerPoolImpl<'db> {
    /// Lend the owner slot to a query without exposing its private type graph.
    /// The checker slot also supports temporarily lending the checker to a resolver.
    pub(crate) fn with_pooled_checker<R>(
        &self,
        file: Option<P<'db, SourceFile<'db>>>,
        query: impl for<'cx> FnOnce(&mut PooledChecker<'db, 'cx>) -> R,
    ) -> R {
        let state = self.create_checkers();
        let slot = file.map_or_else(|| &state.checkers[0], |file| self.file_slot(file));
        let mut worker = slot.lock().unwrap();
        if matches!(*worker, Worker::Pending) {
            let program = self.program.upgrade().expect("checker pool outlived program");
            worker.activate(&program);
        }
        let mut result = None;
        let run = |c: &mut PooledChecker<'db, '_>| result = Some(query(c));
        if matches!(*worker, Worker::Finished) {
            let program = self.program.upgrade().expect("checker pool outlived program");
            worker.run_batch(&program, state, false, |c| {
                run(c);
                false
            });
        } else {
            worker.visit(run);
        }
        result.expect("checker pool did not run query")
    }
}

impl<'db> CheckerPool<'db> for CheckerPoolImpl<'db> {
    fn with_checker(
        &self,
        _ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
        run: &mut dyn for<'cx> FnMut(&mut Checker<'db, 'cx>),
    ) {
        self.with_pooled_checker(file, |c| run(c));
    }

    fn get_checker(
        &self,
        _ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> CheckerHandle<'db, '_> {
        self.get_checker_exclusive(file)
    }
}

// The order in which a checker group visits `count` files: program order, or with `TSRS_CHECKER_ASSIGNMENT=random:<seed>`
// a permutation drawn from the seed (a debug mode that probes visit-order sensitivity).
fn visit_order(count: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    if let CheckerAssignment::Random(seed) = checker_assignment() {
        // Fisher-Yates with splitmix64.
        let mut state = seed ^ 0x9e37_79b9_7f4a_7c15;
        for i in (1..count).rev() {
            let j = (splitmix64(&mut state) % (i as u64 + 1)) as usize;
            order.swap(i, j);
        }
    }
    order
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

// Go `createCheckers`' association step (FENNEL over the import graph, see above).
fn go_associations(program: &Program<'_>, checker_count: usize, concurrent: bool) -> Vec<usize> {
    go_associations_with_adjacency(
        program,
        checker_count,
        &get_import_adjacency(program, concurrent),
    )
}

fn go_associations_with_adjacency(
    program: &Program<'_>,
    checker_count: usize,
    adjacent_files: &[Vec<usize>],
) -> Vec<usize> {
    let files = &program.files;
    let mut base_weights = vec![0i64; files.len()];
    let mut import_counts = vec![0i64; files.len()];
    let mut is_declaration_file = vec![false; files.len()];
    let mut total_base_weight = 0i64;
    let mut declaration_base_weight = 0i64;
    for (i, file) in files.iter().enumerate() {
        let base_weight = get_checker_association_base_weight(
            file.node_count.get() as i64,
            file.text().len() as i64,
        );
        total_base_weight += base_weight;
        if file.is_declaration_file.get() {
            declaration_base_weight += base_weight;
        }
        base_weights[i] = base_weight;
        import_counts[i] = file.imports().len() as i64;
        is_declaration_file[i] = file.is_declaration_file.get();
    }
    let policy =
        get_checker_association_policy(total_base_weight, declaration_base_weight, checker_count);
    if policy.source_file_weight_multiplier != 1 {
        // Apply this before import normalization. The policy intentionally
        // increases both source-file work and the normalized import unit.
        for (i, &declaration) in is_declaration_file.iter().enumerate() {
            if !declaration {
                base_weights[i] *= policy.source_file_weight_multiplier;
            }
        }
    }
    let file_weights = get_checker_association_weights(&base_weights, &import_counts);
    let file_order = get_checker_association_order(
        &file_weights,
        &is_declaration_file,
        policy.prioritize_source_files,
    );
    get_checker_associations_in_order(
        &file_weights,
        adjacent_files,
        file_order.as_deref(),
        checker_count,
        policy.balance_penalty_multiplier,
        None,
    )
}

// tsrs-only: the file assignment a program made by `reuse_program` takes over from `previous`, the pool of the
// program it reuses, instead of computing its own: the files are the same, at the same indices, except for one
// that was reparsed with the same imports. Computing the locality assignment of a large program takes longer than
// the rest of a one-file watch cycle (12 ms of 80 on a 9.4k-file project), and its output is a function of the
// program alone (see CheckerAssignment), so any assignment gives the same diagnostics and emit. The other
// assignments are computed again: `go` keeps tsgo's assignment-dependent cache, and the debug ones should differ
// per program.
fn inherited_associations<'db>(
    program: &Program<'db>,
    checker_count: usize,
    previous: &CheckerPoolImpl<'db>,
) -> Option<(Vec<usize>, Vec<u32>)> {
    let state = previous.state.get()?.assignment.get()?;
    let reusable = matches!(checker_assignment(), CheckerAssignment::Locality)
        && previous.checker_count == checker_count
        && state.associations.len() == program.files.len();
    reusable.then(|| (state.associations.clone(), state.deep.clone()))
}

// tsrs-only: where tsgo's compiler pool at its default checker count (`newCheckerPool`) type checks each file: the
// checker's index and the file's index in the program, in whose order each checker visits its files
// (`forEachCheckerGroupDo`). Files it does not type check are absent. Whatever tsrs's own checker count and assignment,
// this is what tsgo's history-dependent checks saw (`Checker::reports_interface_check_errors`).
pub fn tsgo_default_check_slots<'db>(
    program: &Program<'db>,
) -> FxHashMap<P<'db, SourceFile<'db>>, (u32, u32)> {
    let checker_count = GO_DEFAULT_CHECKERS.min(program.files.len() as i64).max(1) as usize;
    // Called while holding a checker and initializing a OnceLock: nested worker-pool jobs could re-enter either.
    // The import graph comes from the program this one reuses when there is one (`Program::tsgo_import_adjacency`):
    // resolving every import again took 19 of the 21 ms this costs in each one-file watch cycle on a 9.4k-file
    // project. The weights are computed again: an edit can change the reparsed file's text length.
    let associations = if checker_count > 1 {
        let adjacency = program
            .tsgo_import_adjacency
            .get_or_init(|| std::sync::Arc::from(get_import_adjacency(program, false)));
        go_associations_with_adjacency(program, checker_count, adjacency)
    } else {
        vec![0; program.files.len()]
    };
    program
        .files
        .iter()
        .enumerate()
        .filter(|&(_, &file)| !program.skip_type_checking(file, false))
        .map(|(i, &file)| (file, (associations[i] as u32, i as u32)))
        .collect()
}

// The static assignment, and with the locality assignment the deep files (deep_files).
fn compute_associations(
    program: &Program<'_>,
    checker_count: usize,
    weights: &[i64],
    concurrent: bool,
) -> (Vec<usize>, Vec<u32>) {
    if checker_count <= 1 {
        return (vec![0; program.files.len()], Vec::new());
    }
    let (associations, deep) = match checker_assignment() {
        CheckerAssignment::Go => (go_associations(program, checker_count, concurrent), Vec::new()),
        CheckerAssignment::Locality => {
            locality_associations(program, checker_count, weights, concurrent)
        }
        CheckerAssignment::Random(seed) => {
            let mut state = seed;
            let associations =
                std::iter::repeat_with(|| (splitmix64(&mut state) % checker_count as u64) as usize)
                    .take(program.files.len())
                    .collect();
            (associations, Vec::new())
        }
        CheckerAssignment::File(path) => {
            let text = tsrs_core::utf8::read_to_string(path).expect("TSRS_CHECKER_ASSIGNMENT file");
            let associations: Vec<usize> = text
                .lines()
                .map(|l| l.trim().parse::<usize>().unwrap().min(checker_count - 1))
                .collect();
            assert_eq!(
                associations.len(),
                program.files.len(),
                "TSRS_CHECKER_ASSIGNMENT file length"
            );
            (associations, Vec::new())
        }
    };
    if let Ok(path) = std::env::var("TSRS_ASSIGNMENT_DUMP") {
        dump_assignment_inputs(program, &associations, &path);
    }
    (associations, deep)
}

// tsrs-only, opt-in: `--checkerCostCache <file>` (CLI) or TSRS_CHECKER_COST_CACHE=<file>. The locality
// assignment balances the checkers on per-file check seconds measured by a previous run (read from the file
// when it exists) instead of the syntactic weight, and the run writes its own measurements back. Without
// the option nothing is read or written and the assignment depends only on the program.
static CLI_CHECKER_COST_CACHE: OnceLock<String> = OnceLock::new();

pub fn set_checker_cost_cache_from_cli(path: &str) {
    let _ = CLI_CHECKER_COST_CACHE.set(path.to_string());
}

// The cost cache path; None unless the option is set and the locality assignment is used.
fn checker_cost_cache_path<'db>() -> Option<&'db str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        CLI_CHECKER_COST_CACHE
            .get()
            .cloned()
            .or_else(|| std::env::var("TSRS_CHECKER_COST_CACHE").ok())
            .filter(|p| {
                !p.is_empty() && matches!(checker_assignment(), CheckerAssignment::Locality)
            })
    })
    .as_deref()
}

const COST_CACHE_MAGIC: &str = "# tsrs checker cost cache v2";

// One cost cache entry: the check CPU seconds a file took in the previous run and the checker that ran it.
#[derive(Clone, Copy)]
struct CostEntry {
    seconds: f64,
    checker: usize,
}

// The cost cache: `<magic> checkers=<n>`, then `<seconds>\t<checker>\t<file path>` per checked file. Returns
// the entries and the previous run's checker count; a missing, unreadable or foreign file reads as empty, and
// malformed lines are skipped.
fn read_cost_cache(path: &str) -> (FxHashMap<String, CostEntry>, usize) {
    let mut entries = FxHashMap::default();
    let Ok(text) = tsrs_core::utf8::read_to_string(path) else {
        return (entries, 0);
    };
    let mut lines = text.lines();
    let Some(checker_count) = lines
        .next()
        .and_then(|header| header.strip_prefix(COST_CACHE_MAGIC))
        .and_then(|rest| rest.trim().strip_prefix("checkers="))
        .and_then(|n| n.parse::<usize>().ok())
    else {
        return (entries, 0);
    };
    entries.extend(lines.filter_map(|line| {
        let mut fields = line.splitn(3, '\t');
        let (Some(seconds), Some(checker), Some(file)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return None;
        };
        let (Ok(seconds), Ok(checker)) = (seconds.parse::<f64>(), checker.parse::<usize>()) else {
            return None;
        };
        if seconds.is_finite() && seconds >= 0.0 && checker < checker_count {
            Some((file.to_string(), CostEntry { seconds, checker }))
        } else {
            None
        }
    }));
    (entries, checker_count)
}

// Writes the cost cache when it is enabled and more than one checker ran: per type-checked file, its thread CPU
// seconds summed over the checker passes and its checker. Files of other runs are dropped.
pub(crate) fn write_cost_cache<'db>(program: &Program<'db>) {
    use std::fmt::Write;
    // Programs with an external checker pool (language server / API projects) have no cost state to write.
    let (Some(path), Some(state)) = (
        checker_cost_cache_path(),
        program.compiler_checker_pool().and_then(|pool| pool.state.get()),
    ) else {
        return;
    };
    if state.checkers.len() <= 1 {
        return;
    }
    let file_indices: FxHashMap<P<'db, SourceFile<'db>>, usize> =
        program.files.iter().enumerate().map(|(i, &f)| (f, i)).collect();
    let mut measured: Vec<f64> = vec![-1.0; program.files.len()];
    for &(file, seconds) in state.file_cpu.lock().unwrap().iter() {
        if let Some(&i) = file_indices.get(&file) {
            measured[i] = measured[i].max(0.0) + seconds;
        }
    }
    let mut entries: Vec<(&str, f64, usize)> = Vec::new();
    entries.extend(program.files.iter().enumerate().filter_map(|(i, file)| {
        let skipped = (file.is_declaration_file.get() || ast::is_json_source_file(*file))
            && program.skip_type_checking(*file, false);
        if measured[i] >= 0.0 && !skipped {
            Some((file.path().as_str(), measured[i], state.assignment.get()?.owner_at(i)))
        } else {
            None
        }
    }));
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = String::with_capacity(entries.len() * 100);
    let _ = writeln!(out, "{COST_CACHE_MAGIC} checkers={}", state.checkers.len());
    for (file, seconds, checker) in entries {
        let _ = writeln!(out, "{seconds:.6}\t{checker}\t{file}");
    }
    // Write-then-rename so a concurrent reader never sees a partial file; on failure the old cache stays.
    let tmp = format!("{path}.tmp{}", std::process::id());
    if std::fs::write(&tmp, out).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

// tsrs-only: how files are assigned to checkers. `--checkerAssignment <name>` (CLI) or
// TSRS_CHECKER_ASSIGNMENT=<name> (any binary). Assignment changes which checker computes a file's diagnostics and
// how much state is duplicated. TypeScript's own history-dependent cases can also change diagnostics when the
// assignment or visit order changes (notes/open-history-dependence.md).
//   locality (--fast):  directory-subtree groups packed onto checkers with Go's FENNEL (below)
//   go (default):       Go's createCheckers association (FENNEL over single files in program order)
//   file:<path>:        one checker index per line by program file index (experiments)
//   random:<seed>:      a random checker per file and a random visit order in each checker, drawn from the seed
//                       (debug: probes assignment and visit-order sensitivity)
enum CheckerAssignment {
    Locality,
    Go,
    File(String),
    Random(u64),
}

static CLI_CHECKER_ASSIGNMENT: OnceLock<String> = OnceLock::new();

/// `--checkerAssignment <name>`; returns false for an unknown name.
pub fn set_checker_assignment_from_cli(name: &str) -> bool {
    if parse_checker_assignment(name).is_none() {
        return false;
    }
    let _ = CLI_CHECKER_ASSIGNMENT.set(name.to_string());
    // `go` also means Go's check history in the caches that have two behaviours (tsrs_core::compat).
    tsrs_core::compat::set_go_compatible_history(name == "go");
    true
}

fn parse_checker_assignment(name: &str) -> Option<CheckerAssignment> {
    match name {
        "locality" => Some(CheckerAssignment::Locality),
        "go" => Some(CheckerAssignment::Go),
        _ => match name.strip_prefix("random:") {
            Some(seed) => seed.parse::<u64>().ok().map(CheckerAssignment::Random),
            None => name.strip_prefix("file:").map(|p| CheckerAssignment::File(p.to_string())),
        },
    }
}

fn checker_assignment() -> CheckerAssignment {
    let name = match CLI_CHECKER_ASSIGNMENT.get() {
        Some(name) => name.clone(),
        None => std::env::var("TSRS_CHECKER_ASSIGNMENT").unwrap_or_default(),
    };
    if name.is_empty() {
        return if tsrs_core::fast::enabled() {
            CheckerAssignment::Locality
        } else {
            CheckerAssignment::Go
        };
    }
    parse_checker_assignment(&name).unwrap_or_else(|| {
        panic!("unknown checker assignment {name:?} (locality, go, file:<path>, random:<seed>)")
    })
}

// A directory subtree whose checked weight is at most 1/LOCALITY_GROUP_FRACTION of an average checker load is
// kept on one checker.
const LOCALITY_GROUP_FRACTION: i64 = 4;
const LOCALITY_PENALTY_MULTIPLIER: i64 = 1;

// Go's checker count without --checkers.
const GO_DEFAULT_CHECKERS: i64 = 4;
// Every checker adds memory (vscode ~30 MiB, the 38k-file codebase ~0.4 GiB) and duplicated first-touch work, and
// past 32 the check phase stops getting shorter: on a 64-core machine vscode takes 0.82 s at 32 and at 64 checkers
// (notes/perf-checker-64.md; notes/perf-checker-scaling.md for the 1-16 range).
const MAX_DEFAULT_CHECKERS: i64 = 32;
// A checker beyond Go's 4 needs at least this many type-checked files to be worth its creation and duplicated work.
const MIN_CHECKED_FILES_PER_DEFAULT_CHECKER: i64 = 32;
// Up to this many cores every core gets a checker. Parsing and checking are sequential phases, so a checker takes no
// core from the parser; what it costs is memory and the library types it resolves again. On the 16-vCPU README bench,
// 16 checkers instead of 8 cut vscode's wall from 1.38 to 0.85 s, supabase-studio's from 0.95 to 0.68 and t3code-server's
// from 1.69 to 1.42 for 8-30% more peak memory (notes/perf-default-checkers-16.md); on the 8-vCPU bench, 8 instead of
// 4 cut 14-42% (notes/perf-default-checkers-small-machines.md). Above it, half the cores: from 16 to 32 checkers the
// app projects gain 6-23% wall (vscode 32%) for 24-34% more memory (notes/mem-round4.md section 3), and default leaf
// tracking under a memory target stops at 16 (fileregions.rs `MAX_DEFAULT_CHECKERS`).
const SMALL_MACHINE_CHECKERS: i64 = 16;

static GO_DEFAULT_CHECKER_COUNT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Keeps pools from sizing themselves for the whole machine while several projects build at once.
///
/// A project program sizes itself for the build instead (`ProgramOptions::build_checkers`, `fast_build_checkers`),
/// and any other program of the process keeps Go's constant default.
pub fn use_go_default_checker_count() {
    GO_DEFAULT_CHECKER_COUNT.store(true, std::sync::atomic::Ordering::Relaxed);
}

// tsrs-only: --fast's checker count when neither --checkers nor --singleThreaded is given. The default is Go's 4. Fast mode uses half the
// available parallelism but every core up to SMALL_MACHINE_CHECKERS, at most MAX_DEFAULT_CHECKERS, and beyond Go's 4 no
// more than one checker per MIN_CHECKED_FILES_PER_DEFAULT_CHECKER type-checked files: 1 checker on 1 core, 2 on 2, 4 on
// 4, 8 on 8, 16 on 16 to 33, 32 on 64 or more. A checker without a core of its own only repeats work
// (notes/perf-default-checkers-few-cores.md). TypeScript's own history-dependent cases can
// change diagnostics with the count (notes/open-history-dependence.md). The --extendedDiagnostics Types / Symbols /
// Instantiations counters also depend on the count (each checker counts what it creates), and therefore on the
// machine unless --checkers is given.
fn default_checker_count(program: &Program<'_>) -> i64 {
    let by_machine = default_checker_count_by_machine();
    if by_machine <= GO_DEFAULT_CHECKERS {
        return by_machine;
    }
    by_machine
        .min(checked_file_count(program) / MIN_CHECKED_FILES_PER_DEFAULT_CHECKER)
        .max(GO_DEFAULT_CHECKERS)
}

// The files a checker does work for (the same rule as checked_file_weights).
fn checked_file_count(program: &Program<'_>) -> i64 {
    program
        .files
        .iter()
        .filter(|&&f| {
            !((f.is_declaration_file.get() || ast::is_json_source_file(f))
                && program.skip_type_checking(f, false))
        })
        .count() as i64
}

// Go's `--builders` default.
const GO_DEFAULT_BUILDERS: i64 = 4;
// `-b --fast` runs a builder per core up to SMALL_MACHINE_BUILDERS, then one per GO_DEFAULT_CHECKERS cores (a small
// project's checkers there), at most MAX_FAST_BUILDERS (notes/perf-build-fast-defaults.md). On 8 cores, Go's 4 builders
// with one checker each left half the machine idle; on 16 and 32 cores, 16 builders instead of 8 were no faster on a
// 62-project Vue monorepo and raised its peak memory by a quarter.
const SMALL_MACHINE_BUILDERS: i64 = 8;
const MAX_FAST_BUILDERS: i64 = 16;
// A project of a `-b --fast` build gets a checker per this many cores (1 to GO_DEFAULT_CHECKERS) before its size adds
// more. Each checker builds its own copy of the types its files share: on 4 and 8 cores, where the builders fill the
// machine, one checker per small project took 9-17% less wall time and a quarter less CPU than Go's 4 x 4; on 32 cores,
// where the chain of projects that wait for each other decides the wall time, 4 per project were fastest.
const CORES_PER_BUILD_CHECKER: i64 = 8;

/// tsrs-only: `-b --fast`'s builder count without `--builders` or `--singleThreaded`.
///
/// With each builder on a small project (`fast_build_checkers`), they use every core up to 64.
pub fn fast_build_builders(parallelism: i64) -> i64 {
    (parallelism / GO_DEFAULT_CHECKERS)
        .max(parallelism.min(SMALL_MACHINE_BUILDERS))
        .clamp(GO_DEFAULT_BUILDERS, MAX_FAST_BUILDERS)
}

/// tsrs-only: `-b --fast`'s checker count for one project without `--checkers` or `--singleThreaded`.
///
/// One checker per `MIN_CHECKED_FILES_PER_DEFAULT_CHECKER` type-checked files, at least one per
/// `CORES_PER_BUILD_CHECKER` cores (1 to 4) and at most what the program would get checked alone
/// (`default_checkers_for_parallelism`). A large project, which the projects after it
/// usually wait for, is not held to a small project's count: a 1,500-file project in a build of 40 small ones took 34-60%
/// less wall time at 8-32 cores than with 4 checkers. The build's checker budget (`tsrs_execute` orchestrator.rs
/// `CheckerBudget`) bounds how many such projects build at once. As with `default_checker_count`, the count, and with it
/// TypeScript's history-dependent diagnostics and the --extendedDiagnostics counters, depends on the machine.
pub fn fast_build_checkers(parallelism: i64, checked_files: i64) -> i64 {
    let floor = (parallelism / CORES_PER_BUILD_CHECKER).clamp(1, GO_DEFAULT_CHECKERS);
    (checked_files / MIN_CHECKED_FILES_PER_DEFAULT_CHECKER)
        .clamp(floor, default_checkers_for_parallelism(parallelism))
}

// `default_checker_count` before the program's files are known: what the machine allows (the file count only lowers it).
fn default_checker_count_by_machine() -> i64 {
    if !tsrs_core::fast::enabled()
        || GO_DEFAULT_CHECKER_COUNT.load(std::sync::atomic::Ordering::Relaxed)
    {
        return GO_DEFAULT_CHECKERS;
    }
    default_checkers_for_parallelism(cores::available() as i64)
}

// The machine rule of `default_checker_count_by_machine` for a core count. Benchmark comparisons at default settings
// leave the checker count unset so this rule applies.
pub fn default_checkers_for_parallelism(parallelism: i64) -> i64 {
    (parallelism / 2).max(parallelism.min(SMALL_MACHINE_CHECKERS)).clamp(1, MAX_DEFAULT_CHECKERS)
}

/// Determines the checker limit before program files are loaded.
///
/// tsrs-only: the most checkers a program created with these options can get (`checkerPool::new`), known
/// before its files are: `--checkers`, one when single-threaded, else the machine's default (fileregions.rs
/// decides its default with it).
pub fn checker_count_upper_bound(
    options: &tsrs_core::CompilerOptions,
    single_threaded: bool,
) -> usize {
    let count = if single_threaded || options.single_threaded.is_true() {
        1
    } else if let Some(c) = options.checkers {
        c
    } else {
        default_checker_count_by_machine()
    };
    count.clamp(1, 256) as usize
}

// Checker assignment by locality. Checker state duplication comes from files on different checkers that
// resolve the same declarations; files of one directory subtree (a feature folder, a package) resolve
// largely the same ones, more so than direct import edges predict. So: (1) only files that are type checked
// carry weight (Go's weights; skipLibCheck declaration files are never checked and would otherwise take a
// share of a checker's budget; see checked_file_weights), (2) every directory subtree of at most 1/LOCALITY_GROUP_FRACTION of an
// average checker load becomes one group (the shallowest such subtree per file; a file directly inside an
// oversized directory is its own group), (3) the groups are placed with Go's FENNEL step (affinity = import
// edges between groups, 101% load cap) in descending weight order, largest first. Deterministic: paths are
// sorted, groups are numbered in path order, ties are broken by index. Unchecked declaration files go to
// checker 0 (no checker ever runs over them).
fn locality_associations(
    program: &Program<'_>,
    checker_count: usize,
    weights: &[i64],
    concurrent: bool,
) -> (Vec<usize>, Vec<u32>) {
    // tsrs-only: the import graph (built on the worker pool) does not depend on the groups; it is built while they
    // are formed.
    if !concurrent || program.single_threaded() {
        return locality_associations_with(program, checker_count, weights, false, || {
            get_import_targets(program, false)
        });
    }
    std::thread::scope(|s| {
        let targets = s.spawn(|| get_import_targets(program, true));
        locality_associations_with(program, checker_count, weights, true, || {
            targets.join().unwrap()
        })
    })
}

fn locality_associations_with(
    program: &Program<'_>,
    checker_count: usize,
    weights: &[i64],
    concurrent: bool,
    import_targets: impl FnOnce() -> Vec<Vec<usize>>,
) -> (Vec<usize>, Vec<u32>) {
    let files = &program.files;
    let mut order: Vec<usize> = (0..files.len()).filter(|&i| weights[i] > 0).collect();
    let mut associations = vec![0usize; files.len()];
    if order.is_empty() {
        return (associations, Vec::new());
    }
    // A total order (ties by index), so the parallel sort is deterministic.
    let by_path = |&a: &usize, &b: &usize| files[a].path().cmp(files[b].path()).then(a.cmp(&b));
    if concurrent {
        use rayon::prelude::*;
        crate::program::worker_pool().install(|| order.par_sort_unstable_by(by_path));
    } else {
        order.sort_unstable_by(by_path);
    }

    // With a cost cache, groups are formed and placed by measured cost (see measured_file_costs).
    let measured = checker_cost_cache_path().and_then(|path| {
        measured_file_costs(&read_cost_cache(path), checker_count, files, &order, weights)
    });
    let costs: &[i64] = measured.as_ref().map_or(weights, |m| &m.costs);

    let total: i64 = order.iter().map(|&i| costs[i]).sum();
    let threshold = total / (checker_count as i64 * LOCALITY_GROUP_FRACTION);

    // Checked weight of every directory subtree (keys are path prefixes ending before a '/').
    let mut subtree_weights: FxHashMap<&str, i64> = FxHashMap::default();
    for &i in &order {
        let path: &str = files[i].path();
        for (pos, _) in path.match_indices('/') {
            *subtree_weights.entry(&path[..pos]).or_default() += costs[i];
        }
    }
    let mut group_ids: FxHashMap<&str, usize> = FxHashMap::default();
    let mut group_of_file = vec![usize::MAX; files.len()];
    let mut group_weights: Vec<i64> = Vec::new();
    for &i in &order {
        let path: &str = files[i].path();
        let key = path
            .match_indices('/')
            .map(|(pos, _)| &path[..pos])
            .find(|dir| subtree_weights[dir] <= threshold)
            .unwrap_or(path);
        let group = *group_ids.entry(key).or_insert_with(|| {
            group_weights.push(0);
            group_weights.len() - 1
        });
        group_of_file[i] = group;
        group_weights[group] += costs[i];
    }

    // Import edges between groups of checked files, one adjacency entry per file-level edge and direction.
    let import_targets = import_targets();
    let adjacent_files = undirected(&import_targets);
    let mut group_adjacency: Vec<Vec<usize>> = vec![Vec::new(); group_weights.len()];
    for &i in &order {
        for &j in &adjacent_files[i] {
            let (gi, gj) = (group_of_file[i], group_of_file[j]);
            if gj != usize::MAX && gi != gj {
                group_adjacency[gi].push(gj);
            }
        }
    }

    let fennel = |group_weights: &[i64]| {
        let mut group_order: Vec<usize> = (0..group_weights.len()).collect();
        group_order.sort_by(|&a, &b| group_weights[b].cmp(&group_weights[a]).then(a.cmp(&b)));
        let mut affinity = crate::affinity::ModuleAffinity::new(
            files,
            &import_targets,
            &group_of_file,
            &group_adjacency,
            checker_count,
        );
        let mut placed = get_checker_associations_in_order(
            group_weights,
            &group_adjacency,
            Some(&group_order),
            checker_count,
            LOCALITY_PENALTY_MULTIPLIER,
            affinity.as_mut(),
        );
        if let Some(affinity) = &affinity {
            affinity.refine(&mut placed, group_weights, checker_count);
        }
        placed
    };
    let group_associations = match &measured {
        None => fennel(&group_weights),
        Some(measured) => {
            // Each group starts on the checker that ran most of its cached cost in the previous run, so that
            // costs are used in the context they were measured in; then a few groups are moved.
            let mut previous = vec![(usize::MAX, 0i64); group_weights.len()];
            if let Some(file_checkers) = &measured.checkers {
                let mut shares = vec![0i64; group_weights.len() * checker_count];
                for &i in &order {
                    if let Some(c) = file_checkers[i] {
                        shares[group_of_file[i] * checker_count + c] += costs[i].max(1);
                    }
                }
                for (g, previous) in previous.iter_mut().enumerate() {
                    for c in 0..checker_count {
                        if shares[g * checker_count + c] > previous.1 {
                            *previous = (c, shares[g * checker_count + c]);
                        }
                    }
                }
            }
            let mut result = if previous.iter().all(|p| p.0 == usize::MAX) {
                fennel(&group_weights)
            } else {
                vec![usize::MAX; group_weights.len()]
            };
            let mut loads = vec![0i64; checker_count];
            for (g, element) in result.iter_mut().enumerate() {
                if previous[g].0 != usize::MAX {
                    (*element) = previous[g].0;
                }
                if (*element) != usize::MAX {
                    loads[*element] += group_weights[g];
                }
            }
            // Groups without a previous checker (new files) go to the least loaded checker, largest first.
            let mut unplaced: Vec<usize> =
                (0..result.len()).filter(|&g| result[g] == usize::MAX).collect();
            unplaced.sort_by(|&a, &b| group_weights[b].cmp(&group_weights[a]).then(a.cmp(&b)));
            for g in unplaced {
                let c = (0..checker_count).min_by_key(|&c| (loads[c], c)).unwrap();
                result[g] = c;
                loads[c] += group_weights[g];
            }
            refine_group_associations(&mut result, &group_weights, &group_adjacency, checker_count);
            result
        }
    };
    for &i in &order {
        associations[i] = group_associations[group_of_file[i]];
    }
    let deep = deep_files(&import_targets, weights, &associations);
    (associations, deep)
}

struct MeasuredCosts {
    // Per program file: the cached check cost in nanoseconds, or for files without an entry their static
    // weight converted at the average nanoseconds per weight unit of the files that have one.
    costs: Vec<i64>,
    // Per program file, the checker that ran it in the previous run (None without an entry); None when that
    // run used a different checker count.
    checkers: Option<Vec<Option<usize>>>,
}

// None when the cache has no entry for a checked file of this program (first run, other project, ...).
fn measured_file_costs<'db>(
    cache: &(FxHashMap<String, CostEntry>, usize),
    checker_count: usize,
    files: &[P<'db, SourceFile<'db>>],
    order: &[usize],
    weights: &[i64],
) -> Option<MeasuredCosts> {
    let (entries, cached_checker_count) = cache;
    let mut cached: Vec<Option<CostEntry>> = vec![None; files.len()];
    let (mut cached_seconds, mut cached_weight) = (0.0f64, 0i64);
    for &i in order {
        cached[i] = entries.get(files[i].path() as &str).copied();
        if let Some(entry) = cached[i] {
            cached_seconds += entry.seconds;
            cached_weight += weights[i];
        }
    }
    if cached_weight == 0 || cached_seconds <= 0.0 {
        return None;
    }
    let ns_per_weight = cached_seconds * 1e9 / cached_weight as f64;
    let costs = (0..files.len())
        .map(|i| match cached[i] {
            _ if weights[i] == 0 => 0,
            Some(entry) => ((entry.seconds * 1e9) as i64).max(1),
            None => ((weights[i] as f64 * ns_per_weight) as i64).max(1),
        })
        .collect();
    let checkers = (*cached_checker_count == checker_count)
        .then(|| cached.iter().map(|e| e.map(|e| e.checker)).collect());
    Some(MeasuredCosts { costs, checkers })
}

// A group moved to another checker shares less with its new neighbors than with its old ones: measured on the
// private monorepo, the destination checker gains ~1.3x the group's measured cost while the source loses ~1x.
const MOVE_COST_PREMIUM: f64 = 1.3;
const MAX_REFINE_MOVES: usize = 64;
const REFINE_START_IMBALANCE: f64 = 0.03;
const REFINE_STOP_IMBALANCE: f64 = 0.01;

// Moves single groups off the most loaded checker (by measured cost) while that lowers the predicted maximum
// load by more than 0.25% of the mean. Starting from the previous run's placement, few moves keep most groups in
// the context their costs were measured in, and later runs correct what a move mispredicted. Deterministic for a
// given cache: ties go to the stronger import affinity to the destination, then to the lower group and checker.
#[expect(
    clippy::float_cmp,
    reason = "Exact score ties preserve the deterministic scheduling tie-breaker."
)]
fn refine_group_associations(
    associations: &mut [usize],
    costs: &[i64],
    adjacency: &[Vec<usize>],
    checker_count: usize,
) {
    let mut loads = vec![0f64; checker_count];
    for (g, &c) in associations.iter().enumerate() {
        loads[c] += costs[g] as f64;
    }
    let mean = loads.iter().sum::<f64>() / checker_count as f64;
    let min_gain = mean * 0.0025;
    let mut affinity = vec![0i64; checker_count];
    for moves in 0..MAX_REFINE_MOVES {
        let heavy = (0..checker_count)
            .max_by(|&a, &b| loads[a].total_cmp(&loads[b]).then(b.cmp(&a)))
            .unwrap();
        // Measured loads vary by a few percent run to run: leave a placement alone unless its slowest checker is
        // REFINE_START_IMBALANCE above the mean, then move groups until it is within REFINE_STOP_IMBALANCE.
        let imbalance = loads[heavy] / mean - 1.0;
        if imbalance < if moves == 0 { REFINE_START_IMBALANCE } else { REFINE_STOP_IMBALANCE } {
            break;
        }
        let mut best: Option<(f64, i64, usize, usize)> = None; // (new max, -affinity gain, group, destination)
        for (g, element) in costs.iter().enumerate() {
            if associations[g] != heavy {
                continue;
            }
            affinity.fill(0);
            for &n in &adjacency[g] {
                affinity[associations[n]] += 1;
            }
            let cost = (*element) as f64;
            for dest in 0..checker_count {
                if dest == heavy {
                    continue;
                }
                let mut new_max =
                    (loads[heavy] - cost).max(cost.mul_add(MOVE_COST_PREMIUM, loads[dest]));
                for (c, element) in loads[..checker_count].iter().enumerate() {
                    if c != heavy && c != dest {
                        new_max = new_max.max(*element);
                    }
                }
                let key = (new_max, affinity[heavy] - affinity[dest], g, dest);
                if best.is_none_or(|b| {
                    key.0 < b.0 || key.0 == b.0 && (key.1, key.2, key.3) < (b.1, b.2, b.3)
                }) {
                    best = Some(key);
                }
            }
        }
        let Some((new_max, _, g, dest)) = best else {
            break;
        };
        if new_max > loads[heavy] - min_gain {
            break;
        }
        loads[heavy] -= costs[g] as f64;
        loads[dest] = (costs[g] as f64).mul_add(MOVE_COST_PREMIUM, loads[dest]);
        associations[g] = dest;
    }
}

// Go's file weights (base work, regime-2 source multiplier, normalized import fanout) for the files a checker
// processes; 0 for declaration and JSON files that are not type checked (skipLibCheck / skipDefaultLibCheck;
// JSON files are never checked): no checker does work for them. Other source files keep their weight even
// when not type checked (noCheck, JS without checkJs), since declaration diagnostics still use their checker.
// Go's 4x source multiplier separates checked sources from declaration files that are mostly not checked; here
// unchecked files already weigh 0, so declaration files that are checked (no skipLibCheck) get it too. Measured
// on webpack (642 checked declaration files): 393 ns of check CPU per base unit for declaration files, 536 for
// sources; with 4 checkers the slowest checker (the one holding the lib files) went from 53% to 12% above the mean.
fn checked_file_weights(program: &Program<'_>) -> Vec<i64> {
    let files = &program.files;
    let checked: Vec<bool> = files
        .iter()
        .map(|&f| {
            !((f.is_declaration_file.get() || ast::is_json_source_file(f))
                && program.skip_type_checking(f, false))
        })
        .collect();
    let base_weights: Vec<i64> = files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if !checked[i] {
                return 0;
            }
            let base = get_checker_association_base_weight(
                f.node_count.get() as i64,
                f.text().len() as i64,
            );
            base * CHECKER_ASSOCIATION_SOURCE_FILE_WEIGHT_MULTIPLIER
        })
        .collect();
    let import_counts: Vec<i64> = files
        .iter()
        .enumerate()
        .map(|(i, f)| if checked[i] { f.imports().len() as i64 } else { 0 })
        .collect();
    get_checker_association_weights(&base_weights, &import_counts)
}

// TSRS_ASSIGNMENT_DUMP=<path>: writes the assignment inputs for offline experiments: `<path>.files.tsv`
// (index, checked, declaration, node count, text length, import count, association, file name) and
// `<path>.edges.tsv` (directed resolved in-program imports, by file index).
fn dump_assignment_inputs<'db>(program: &Program<'db>, associations: &[usize], path: &str) {
    use std::fmt::Write;
    let files = &program.files;
    let mut out = String::new();
    for (i, &file) in files.iter().enumerate() {
        let _ = writeln!(
            out,
            "{i}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            !program.skip_type_checking(file, false) as u8,
            file.is_declaration_file.get() as u8,
            file.node_count.get(),
            file.text().len(),
            file.imports().len(),
            associations[i],
            file.file_name()
        );
    }
    std::fs::write(format!("{path}.files.tsv"), out).expect("TSRS_ASSIGNMENT_DUMP");
    let file_indices: FxHashMap<P<'db, SourceFile<'db>>, usize> =
        files.iter().enumerate().map(|(i, &f)| (f, i)).collect();
    let mut out = String::new();
    for (file_index, file) in files.iter().enumerate() {
        let Some(resolved_modules) = program.resolved_modules.get(file.path()) else {
            continue;
        };
        let mut targets: Vec<usize> = resolved_modules
            .values()
            .filter(|r| r.is_resolved())
            .filter_map(|r| program.get_source_file_for_resolved_module(r.resolved_file_name))
            .filter_map(|f| file_indices.get(&f).copied())
            .filter(|&t| t != file_index)
            .collect();
        targets.sort_unstable();
        for t in targets {
            let _ = writeln!(out, "{file_index}\t{t}");
        }
    }
    std::fs::write(format!("{path}.edges.tsv"), out).expect("TSRS_ASSIGNMENT_DUMP");
}

// getImportAdjacency returns an undirected import graph represented by file index.
fn get_import_adjacency(program: &Program<'_>, concurrent: bool) -> Vec<Vec<usize>> {
    undirected(&get_import_targets(program, concurrent))
}

// The in-program files each program file imports (resolved, other than itself), by file index.
fn get_import_targets<'db>(program: &Program<'db>, concurrent: bool) -> Vec<Vec<usize>> {
    let files = &program.files;
    let mut file_indices: FxHashMap<P<'db, SourceFile<'db>>, usize> = FxHashMap::default();
    file_indices.extend(files.iter().enumerate().map(|(i, &file)| (file, i)));
    // The in-program import targets of each file, in resolution-map order (looking a resolved file name up
    // normalizes it, so this part runs on the worker pool); the adjacency lists are then built in file order.
    let targets_of = |file_index: usize| -> Vec<usize> {
        let Some(resolved_modules) = program.resolved_modules.get(files[file_index].path()) else {
            return Vec::new();
        };
        // Go iterates the resolution map in random order; FENNEL only counts neighbors, so the
        // order of entries within an adjacency list does not affect the result.
        resolved_modules
            .values()
            .filter(|resolved| resolved.is_resolved())
            .filter_map(|resolved| {
                program.get_source_file_for_resolved_module(resolved.resolved_file_name)
            })
            .filter_map(|imported_file| file_indices.get(&imported_file).copied())
            .filter(|&imported_index| imported_index != file_index)
            .collect()
    };
    let targets: Vec<Vec<usize>> = if !concurrent || program.single_threaded() {
        (0..files.len()).map(targets_of).collect()
    } else {
        use rayon::prelude::*;
        crate::program::worker_pool()
            .install(|| (0..files.len()).into_par_iter().map(targets_of).collect())
    };
    targets
}

fn undirected(targets: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut adjacent_files: Vec<Vec<usize>> = vec![Vec::new(); targets.len()];
    for (file_index, file_targets) in targets.iter().enumerate() {
        for &imported_index in file_targets {
            adjacent_files[file_index].push(imported_index);
            adjacent_files[imported_index].push(file_index);
        }
    }
    adjacent_files
}

// tsrs-only: the length of the longest chain of in-program imports below each file. The files of a strongly connected
// component (an import cycle) share a depth: one more than the deepest component they import from outside it.
// Iterative Tarjan: components complete in reverse topological order, so every component a completed one imports
// from has its depth already.
pub fn import_depths(targets: &[Vec<usize>]) -> Vec<u32> {
    const NONE: u32 = u32::MAX;
    let n = targets.len();
    let mut index = vec![NONE; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut component = vec![NONE; n];
    let mut component_depth: Vec<u32> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    // (file, next target to visit)
    let mut work: Vec<(usize, usize)> = Vec::new();
    let mut next = 0u32;
    for root in 0..n {
        if index[root] != NONE {
            continue;
        }
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        work.push((root, 0));
        while let Some(top) = work.last_mut() {
            let (v, k) = *top;
            if let Some(&w) = targets[v].get(k) {
                top.1 += 1;
                if index[w] == NONE {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(u, _)) = work.last() {
                low[u] = low[u].min(low[v]);
            }
            if low[v] == index[v] {
                let c = component_depth.len() as u32;
                let start = stack.iter().rposition(|&x| x == v).unwrap();
                for &x in &stack[start..] {
                    component[x] = c;
                    on_stack[x] = false;
                }
                let mut depth = 0;
                for &x in &stack[start..] {
                    for &w in &targets[x] {
                        if component[w] != c {
                            depth = depth.max(component_depth[component[w] as usize] + 1);
                        }
                    }
                }
                stack.truncate(start);
                component_depth.push(depth);
            }
        }
    }
    component.iter().map(|&c| component_depth[c as usize]).collect()
}

// tsrs-only (notes/perf-deep-files.md): the files at the top of the import graph, which their owner checks first and
// keeps from thieves. Program order is dependencies first, so the back of a queue, where thieves take, holds the files
// that import the most of the program (entry points, composition roots, the tests of whole services); a thief that
// takes one builds the types of everything it imports again, which the owner, checking that neighborhood, builds
// once. A deep file is a checked file (weight above 0) whose import depth (`import_depths`) is at least
// DEEP_FILE_DEPTH of the deepest checked file's, plus the checked files of the same checker that it imports directly.
// By program file index. `TSRS_DEEP_FILES=0` turns this off, for A/B runs on one binary.
fn deep_files(import_targets: &[Vec<usize>], weights: &[i64], associations: &[usize]) -> Vec<u32> {
    if !deep_files_enabled() {
        return Vec::new();
    }
    let depths = import_depths(import_targets);
    let max = (0..weights.len()).filter(|&i| weights[i] > 0).map(|i| depths[i]).max().unwrap_or(0);
    let min = ((f64::from(max) * DEEP_FILE_DEPTH).ceil() as u32).max(1);
    let mut deep: Vec<u32> = (0..weights.len())
        .filter(|&i| weights[i] > 0 && depths[i] >= min)
        .map(|i| i as u32)
        .collect();
    let mut seen = vec![false; weights.len()];
    for &d in &deep {
        seen[d as usize] = true;
    }
    for k in 0..deep.len() {
        let d = deep[k] as usize;
        for &t in &import_targets[d] {
            if !seen[t] && weights[t] > 0 && associations[t] == associations[d] {
                seen[t] = true;
                deep.push(t as u32);
            }
        }
    }
    deep
}

// A fraction of the deepest file's depth, not a number of levels below it: three levels marked 712 of webpack's 909
// files (notes/perf-deep-files.md).
const DEEP_FILE_DEPTH: f64 = 0.95;

fn deep_files_enabled() -> bool {
    static VALUE: OnceLock<bool> = OnceLock::new();
    *VALUE.get_or_init(|| !std::env::var("TSRS_DEEP_FILES").is_ok_and(|v| v == "0"))
}
