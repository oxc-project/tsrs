#![forbid(unsafe_code)]
mod local;
use local::{Access, Checkout, Live};
use tsrs_compiler::checkerpool::LocalChecker;

use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;
use tsrs_ast::{Diagnostic, SourceFile};
use tsrs_compiler::{
    CheckerHandle, CheckerPool, PooledChecker, Program, sort_and_deduplicate_diagnostics,
};
use tsrs_core::arena::{Region, RegionScope};
use tsrs_core::context::{CheckerLifetime, Context, get_checker_lifetime, get_request_id};

use crate::memregions::log_region;
use tsrs_core::P;

use crate::background::{Timer, after_scoped};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckerPoolOptions {
    // MaxCheckers controls the total number of checker slots per project
    // (1 dedicated diagnostics checker + N-1 query checkers). Minimum 2.
    // Zero uses the default (4).
    pub max_checkers: usize,
    // IdleTimeout controls how long an idle checker is kept
    // before being disposed. Zero uses the default (30s).
    pub idle_timeout: Duration,
}

// Go's buffered channel used as a counting semaphore (`sem <- struct{}{}` / `<-sem`).
struct Semaphore {
    state: Mutex<SemaphoreState>,
    capacity: usize,
    freed: Condvar,
}

#[derive(Default)]
struct SemaphoreState {
    used: usize,
    /// Acquirers waiting on `freed` (counted under the lock, so a release with none skips the wake).
    waiters: usize,
}

impl Semaphore {
    fn new(capacity: usize) -> Semaphore {
        Semaphore { state: Mutex::default(), capacity, freed: Condvar::new() }
    }

    fn acquire(&self) {
        let mut state = self.state.lock().unwrap();
        if state.used >= self.capacity {
            // Waits for another request's checker without holding a run slot (`runslots`).
            drop(state);
            state = tsrs_core::runslots::blocking(|| {
                let mut state = self.state.lock().unwrap();
                while state.used >= self.capacity {
                    state.waiters += 1;
                    state = self.freed.wait(state).unwrap();
                    state.waiters -= 1;
                }
                state
            });
        }
        state.used += 1;
    }

    fn release(&self) {
        let waiters = {
            let mut state = self.state.lock().unwrap();
            state.used -= 1;
            state.waiters
        };
        // A wake is a system call even when nobody waits.
        if waiters > 0 {
            self.freed.notify_one();
        }
    }
}

// checkerPool manages three categories of type checkers for a project:
//
//   - Diagnostics (index 0): A single checker for LSP diagnostics, providing
//     consistent walk order. Idle-cleaned.
//   - Temporary (indices 1+): Ephemeral query checkers for LSP operations.
//     Idle-cleaned after a configurable timeout.
//   - API: A single checker for API operations, providing stable
//     instance identity for reference equality on type/symbol handles.
//     Never idle-cleaned.
pub struct CheckerPoolImpl<'db> {
    workers: tsrs_core::scoped::Workers<'db>,
    identity: Arc<()>,
    opts: CheckerPoolOptions,
    program: Weak<Program<'db>>,

    mu: Mutex<CheckerPoolState<'db>>,

    diag_sem: Semaphore,
    query_sem: Semaphore,
    persistent_sem: Semaphore,

    log: Box<dyn Fn(&str) + Send + Sync>,
    self_ref: Weak<CheckerPoolImpl<'db>>,

    // Callback-only slots own their semantic records and need no region or lease.
    // A direct checker handle can publish data beyond its checkout. Track its region (keyed by
    // the checker's instance ID): while it is created and while it is held, the region is the holding thread's
    // allocation target. Go drops a disposed checker and the GC frees it once nothing refers to its data; here a
    // disposed checker and its region are freed once no request that held it can still use its data (its leases,
    // see `checkerDataLease`), unless its data may be referenced from pool- or program-lifetime structures: the
    // checker was held without a lease (`pinned`; the API checker always is) or something stored its data in such a
    // structure (`Region::escaped`: global diagnostics, the program's declaration diagnostics cache, the include
    // processor's diagnostics). Those are parked until the pool is freed. Declared last: dropped after the checkers in `mu`.
    parked: Mutex<Vec<Live<'db>>>,
    instances: Mutex<FxHashMap<u32, CheckerInstance<'db>>>,
}

// Occupied slots retain only the instance ID while a handle owns the checker.
// A held slot cannot be selected for a concurrent request, even one with the same ID.
#[derive(Default)]
enum Slot<'db> {
    #[default]
    Vacant,
    Idle(Live<'db>),
    Held(u32),
}

impl<'db> Slot<'db> {
    fn id(&self) -> Option<u32> {
        match self {
            Self::Vacant => None,
            Self::Idle(checker) => Some(checker.owner_id()),
            Self::Held(id) => Some(*id),
        }
    }

    fn checkout(&mut self) -> Live<'db> {
        let checker = self.take_idle().expect("expected an idle checker");
        *self = Self::Held(checker.owner_id());
        checker
    }

    fn checkin(&mut self, checker: Live<'db>) {
        assert!(matches!(self, Self::Held(id) if *id == checker.owner_id()));
        *self = Self::Idle(checker);
    }

    fn take_idle(&mut self) -> Option<Live<'db>> {
        match std::mem::take(self) {
            Self::Idle(checker) => Some(checker),
            Self::Vacant => None,
            Self::Held(_) => panic!("a held checker cannot be removed"),
        }
    }
}

struct CheckerPoolState<'db> {
    // discarded is set when the pool's program has been replaced. The pool
    // remains fully functional but stops its idle-cleanup timer so that
    // query checkers are not disposed until the pool is GC'd.
    discarded: bool,

    // checkers[0] is the diagnostics checker.
    // checkers[1:] are ephemeral query checkers.
    // All are idle-cleaned.
    checkers: Vec<Slot<'db>>,
    file_associations: FxHashMap<P<'db, SourceFile<'db>>, usize>, // file → query checker index (1+)
    request_associations: FxHashMap<String, usize>,               // requestID → checker index

    // lastReleased tracks when each checker was last released.
    last_released: Vec<Option<Instant>>,

    // cleanupTimer is reset each time a checker is released.
    // When it fires, idle checkers are disposed.
    cleanup_timer: Option<Timer>,

    // persistentChecker is the API checker. It is never idle-cleaned,
    // providing stable instance identity for API clients.
    persistent_checker: Slot<'db>,

    global_diag_accumulated: Vec<P<'db, Diagnostic<'db>>>,
    global_diag_changed: bool,
    global_diag_checker_count: Vec<usize>, // per-checker count of globals last seen
}

// Region bookkeeping of one checker (see `checkerPool::instances`). Dropping it frees the disposed checker, then the
// region (field order).
struct CheckerInstance<'db> {
    // Disposed, waiting for its last lease to end.
    disposed: Option<Live<'db>>,
    region: Region,
    // Live leases of requests that held the checker.
    leases: usize,
    // Held without a lease: whoever held it may use its data for as long as the program lives.
    pinned: bool,
}

// tsrs-only (memory regions): a request's claim on the data of the checkers it held. Go's language service keeps
// using a checker's results after releasing it (diagnostics are converted after `GetSemanticDiagnostics` returned the
// checker), which the GC makes safe; here a disposed checker's region is freed only once every request that held it
// is done. The server adds one to each request's context (`with_checker_data_lease`) and makes it the thread's lease
// while the handler runs (`enter_checker_data_lease`: call hierarchy and file rename take checkers with
// `context.Background()`, as in Go); it ends when the last clone of that context and the last scope are dropped,
// after the handler returned.
#[derive(Default)]
struct CheckerDataLease {
    // Retain each pool even after the request releases its snapshot.
    // Check-in detaches the checker's request context before storing it.
    held: Mutex<Vec<(Arc<()>, u32, tsrs_core::scoped::Trigger)>>,
}

// The context value (`Context::value` hands out references; the thread's lease needs its own handle).
struct CheckerDataLeaseKey(Arc<CheckerDataLease>);

thread_local! {
    static THREAD_LEASE: std::cell::RefCell<Option<Arc<CheckerDataLease>>> = const { std::cell::RefCell::new(None) };
}

// While alive, checkers this thread takes with a context that has no lease get the lease of `ctx`
// (`enter_checker_data_lease`).
pub struct CheckerDataLeaseScope {
    saved: Option<Arc<CheckerDataLease>>,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Drop for CheckerDataLeaseScope {
    fn drop(&mut self) {
        let saved = self.saved.take();
        THREAD_LEASE.with(|l| *l.borrow_mut() = saved);
    }
}

pub fn enter_checker_data_lease(ctx: &Context) -> CheckerDataLeaseScope {
    let lease = ctx.value::<CheckerDataLeaseKey>().map(|k| Arc::clone(&k.0));
    let saved = THREAD_LEASE.with(|l| std::mem::replace(&mut *l.borrow_mut(), lease));
    CheckerDataLeaseScope { saved, _not_send: std::marker::PhantomData }
}

impl Drop for CheckerDataLease {
    fn drop(&mut self) {
        for (_, _, release) in std::mem::take(self.held.get_mut().unwrap()) {
            release.release();
        }
    }
}

// A context whose holders get a lease (see `checkerDataLease`).
pub fn with_checker_data_lease(ctx: &Context) -> Context {
    ctx.with_value(CheckerDataLeaseKey(Arc::new(CheckerDataLease::default())))
}

// mergeGlobalDiagnosticsFromCheckerLocked's merge. Region hook: the pool keeps the regions of the diagnostics it
// accumulates, including those a merged copy refers to (`compact_and_merge_related_infos` clones a diagnostic outside
// the checker's region, sharing its text, chain and related information).
pub fn accumulate_global_diagnostics<'db>(
    all: &[P<'db, Diagnostic<'db>>],
) -> Vec<P<'db, Diagnostic<'db>>> {
    let accumulated = sort_and_deduplicate_diagnostics(all);
    for &d in &accumulated {
        tsrs_ast::note_diagnostic_escape(d);
    }
    accumulated
}

// checkerpool.go:84
pub fn new_checker_pool<'db>(
    mut opts: CheckerPoolOptions,
    program: &Program<'db>,
    log: Option<Box<dyn Fn(&str) + Send + Sync>>,
) -> Arc<CheckerPoolImpl<'db>> {
    if opts.max_checkers == 0 {
        opts.max_checkers = 4;
    } else if opts.max_checkers < 2 {
        opts.max_checkers = 2; // at least 1 diagnostics + 1 query checker
    }
    if opts.idle_timeout.is_zero() {
        opts.idle_timeout = Duration::from_secs(30);
    }
    let query_slots = opts.max_checkers - 1;
    let log = log.unwrap_or_else(|| Box::new(|_msg: &str| {}));
    Arc::new_cyclic(|self_ref| CheckerPoolImpl {
        workers: program.db.workers.clone(),
        identity: Arc::new(()),
        program: program.downgrade(),
        opts,
        mu: Mutex::new(CheckerPoolState {
            discarded: false,
            checkers: std::iter::repeat_with(Slot::default).take(opts.max_checkers).collect(),
            file_associations: FxHashMap::default(),
            request_associations: FxHashMap::default(),
            last_released: vec![None; opts.max_checkers],
            cleanup_timer: None,
            persistent_checker: Slot::Vacant,
            global_diag_accumulated: Vec::new(),
            global_diag_changed: false,
            global_diag_checker_count: vec![0; opts.max_checkers],
        }),
        diag_sem: Semaphore::new(1),
        query_sem: Semaphore::new(query_slots),
        persistent_sem: Semaphore::new(1),
        log,
        self_ref: Weak::clone(self_ref),
        parked: Mutex::new(Vec::new()),
        instances: Mutex::new(FxHashMap::default()),
    })
}

// The anonymous label is only for logs. A slot records exclusivity independently of request IDs.
fn hold_tag(request_id: &str) -> &str {
    if request_id.is_empty() { "<anonymous>" } else { request_id }
}

// The `CheckerPool` the program calls (Go: `*checkerPool` itself).
pub struct CheckerPoolHandle<'db>(pub(crate) Arc<CheckerPoolImpl<'db>>);

impl<'db> CheckerPool<'db> for CheckerPoolHandle<'db> {
    fn with_checker(
        &self,
        ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
        run: &mut dyn for<'cx> FnMut(&mut tsrs_checker::Checker<'db, 'cx>),
    ) {
        self.0.with_checker(ctx, file, run);
    }

    fn get_checker(
        &self,
        ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> CheckerHandle<'db, '_> {
        self.0.get_checker(ctx, file)
    }
}

impl<'db> CheckerPoolImpl<'db> {
    // A direct handle needs program-lifetime types. The callback API can
    // instead borrow the slot's own records for the duration of a query.
    fn new_pooled_checker(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        pinned: bool,
        access: Access,
    ) -> Live<'db> {
        let program = self.live_owner();
        if access == Access::Scoped {
            return Live::Scoped(LocalChecker::new_for_project(&program));
        }
        // The checker borrows the program graph. A direct client may use
        // its lease for extra storage or just register a cleanup callback.
        let region = Region::new(0);
        let checker = {
            let _scope = region.enter();
            Live::Retained(PooledChecker::new(tsrs_checker::new_checker(
                db,
                program.checker_host(),
            )))
        };
        self.instances.lock().unwrap().insert(
            checker.owner_id(),
            CheckerInstance { disposed: None, region, leases: 0, pinned },
        );
        checker
    }

    // Region hook: while a checker is held, its region is the holder's allocation target and the program's owner
    // is kept alive. The holder's request takes a lease on the checker's data (`checkerDataLease`, from `ctx` or the
    // thread); a holder without one pins the checker. `ctx` is None for the API checker, which is always pinned.
    fn enter_checker_region(
        &self,
        ctx: Option<&Context>,
        key: u32,
    ) -> (RegionScope, Arc<Program<'db>>) {
        let lease = ctx.and_then(|ctx| {
            ctx.value::<CheckerDataLeaseKey>()
                .map(|k| Arc::clone(&k.0))
                .or_else(|| THREAD_LEASE.with(|l| l.borrow().clone()))
        });
        let region = {
            let mut instances = self.instances.lock().unwrap();
            let instance = instances.get_mut(&key).expect("missing region for live checker");
            match lease {
                Some(lease) => {
                    let mut held = lease.held.lock().unwrap();
                    if !held
                        .iter()
                        .any(|(identity, k, _)| *k == key && Arc::ptr_eq(identity, &self.identity))
                    {
                        let pool = self.self_ref.upgrade().expect("checker pool active");
                        let release = self.workers.register(move || pool.end_lease(key));
                        held.push((Arc::clone(&self.identity), key, release));
                        instance.leases += 1;
                    }
                }
                None => instance.pinned = true,
            }
            instance.region.clone()
        };
        (region.enter(), self.live_owner())
    }

    // A lease on checker `key` ended (`checkerDataLease`): frees the checker if it was disposed and this was its last.
    fn end_lease(&self, key: u32) {
        let mut instances = self.instances.lock().unwrap();
        let Some(instance) = instances.get_mut(&key) else {
            return;
        };
        instance.leases -= 1;
        if instance.leases > 0 || instance.disposed.is_none() {
            return;
        }
        let instance = instances.remove(&key).unwrap();
        drop(instances);
        self.free_or_park(key, instance);
    }

    // Frees a disposed checker and its region, or parks it until the pool is freed if its data may be referenced
    // from longer-lived structures (see `parked`).
    fn free_or_park(&self, key: u32, mut instance: CheckerInstance<'db>) {
        if instance.pinned || instance.region.escaped() {
            log_region(|| {
                format!(
                    "checker {key}: parked (pinned {}, escaped {})",
                    instance.pinned,
                    instance.region.escaped()
                )
            });
            self.parked.lock().unwrap().extend(instance.disposed.take());
            self.instances.lock().unwrap().insert(key, instance);
            return;
        }
        log_region(|| {
            format!(
                "checker {key}: freed (region {} KiB, {} KiB used)",
                instance.region.allocated_bytes() >> 10,
                instance.region.used_bytes() >> 10
            )
        });
        drop(instance);
    }

    fn live_owner(&self) -> Arc<Program<'db>> {
        self.program.upgrade().expect("checker pool used after its program was freed")
    }

    /// Run a single query without allowing the checker or its types to escape.
    pub fn with_checker<R>(
        &self,
        ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
        query: impl for<'cx> FnOnce(&mut tsrs_checker::Checker<'db, 'cx>) -> R,
    ) -> R {
        self.checkout(ctx, file, Access::Scoped).run(query)
    }

    // checkerpool.go:123
    pub fn get_checker(
        &self,
        ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
    ) -> CheckerHandle<'db, 'db> {
        self.checkout(ctx, file, Access::Retained).retained()
    }

    fn checkout(
        &self,
        ctx: &Context,
        file: Option<P<'db, SourceFile<'db>>>,
        access: Access,
    ) -> Checkout<'db> {
        // Hold the program across the semaphore wait and checker creation. A successful
        // checkout takes a reference of its own until release.
        let owner = self.live_owner();
        let db = owner.db;
        let lifetime = get_checker_lifetime(ctx);
        let mut request_id = get_request_id(ctx).to_string();

        // Request affinity is cleaned up via context.AfterFunc when the request
        // context is done. If the context can never be canceled (ctx.Done() == nil,
        // e.g. context.Background()), that cleanup would never run and
        // requestAssociations would grow unboundedly, so disable affinity entirely.
        if ctx.done_is_nil() {
            request_id.clear();
        }

        match lifetime {
            CheckerLifetime::Diagnostics => {
                self.get_diagnostics_checker(db, ctx, &request_id, access)
            }
            CheckerLifetime::API => self.get_persistent_checker(db),
            CheckerLifetime::Temporary => {
                self.get_query_checker(db, ctx, &request_id, file, access)
            }
        }
    }

    // checkerpool.go:158
    // tryReacquireForRequest claims a semaphore slot, then checks whether the given
    // request has an idle associated checker. The caller must provide the
    // appropriate semaphore channel and indicate whether this is a diagnostics
    // request (isDiag). If the associated checker is in the wrong category
    // (e.g. a diagnostics index for a query request), the association is deleted
    // and normal acquisition proceeds.
    //
    // Request affinity is only a preference for an idle checker, not permission to
    // reuse a held checker: concurrent acquisitions can share the same request ID.
    // Returns (checker, release, true) if the checker was reclaimed.
    // Returns (nil, nil, false) if the caller must proceed with
    // normal acquisition — in this case, a semaphore slot has already been claimed.
    // Must NOT be called with p.mu held.
    fn try_reacquire_for_request(
        &self,
        ctx: &Context,
        request_id: &str,
        sem: &Semaphore,
        is_diag: bool,
        access: Access,
    ) -> Option<Checkout<'db>> {
        sem.acquire();
        if request_id.is_empty() {
            return None;
        }

        let mut st = self.mu.lock().unwrap();
        let index = *st.request_associations.get(request_id)?;

        // Validate that the associated index matches the expected category.
        // Index 0 is for diagnostics; indices 1+ are for queries.
        if (is_diag && index != 0) || (!is_diag && index == 0) {
            st.request_associations.remove(request_id);
            return None;
        }

        match st.checkers[index] {
            Slot::Vacant => {
                st.request_associations.remove(request_id);
                None
            }
            Slot::Held(_) => None,
            Slot::Idle(_) => Some(self.create_release(ctx, &mut st, request_id, index, access)),
        }
    }

    // checkerpool.go:194
    // getDiagnosticsChecker returns the dedicated diagnostics checker (index 0).
    // Creates it on first use. Blocks on diagSem if it's currently in use.
    fn get_diagnostics_checker(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        request_id: &str,
        access: Access,
    ) -> Checkout<'db> {
        const DIAG_INDEX: usize = 0;

        if let Some(handle) =
            self.try_reacquire_for_request(ctx, request_id, &self.diag_sem, true, access)
        {
            return handle;
        }

        // Token consumed — proceed with normal acquisition.
        let mut st = self.mu.lock().unwrap();

        if matches!(st.checkers[DIAG_INDEX], Slot::Vacant) {
            (self.log)("checkerpool: Creating diagnostics checker");
            st.checkers[DIAG_INDEX] = Slot::Idle(self.new_pooled_checker(db, false, access));
        }

        (self.log)(&format!(
            "checkerpool: Acquired diagnostics checker for request {}",
            hold_tag(request_id)
        ));
        if !request_id.is_empty() && !st.request_associations.contains_key(request_id) {
            st.request_associations.insert(request_id.to_string(), DIAG_INDEX);
            self.register_request_cleanup(ctx, request_id);
        }
        self.create_release(ctx, &mut st, request_id, DIAG_INDEX, access)
    }

    // checkerpool.go:226
    // getQueryChecker returns an ephemeral query checker from indices 1+.
    // Uses request affinity, then file affinity, then finds/creates.
    // Blocks on querySem if all query slots are in use.
    fn get_query_checker(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        request_id: &str,
        file: Option<P<'db, SourceFile<'db>>>,
        access: Access,
    ) -> Checkout<'db> {
        if let Some(handle) =
            self.try_reacquire_for_request(ctx, request_id, &self.query_sem, false, access)
        {
            return handle;
        }

        // Token consumed — proceed with normal acquisition.
        let mut st = self.mu.lock().unwrap();

        // Try file affinity.
        if let Some(file) = file
            && let Some(&index) = st.file_associations.get(&file)
            && index > 0
            && matches!(st.checkers[index], Slot::Idle(_))
        {
            if !request_id.is_empty() && !st.request_associations.contains_key(request_id) {
                st.request_associations.insert(request_id.to_string(), index);
                self.register_request_cleanup(ctx, request_id);
            }
            return self.create_release(ctx, &mut st, request_id, index, access);
        }

        // Find any available query checker or create one.
        let index = self.find_or_create_query_checker_locked(db, &mut st, access);
        (self.log)(&format!(
            "checkerpool: Acquired query checker {} for request {}",
            index,
            hold_tag(request_id)
        ));
        if !request_id.is_empty() && !st.request_associations.contains_key(request_id) {
            st.request_associations.insert(request_id.to_string(), index);
            self.register_request_cleanup(ctx, request_id);
        }
        if let Some(file) = file {
            st.file_associations.insert(file, index);
        }
        self.create_release(ctx, &mut st, request_id, index, access)
    }

    // checkerpool.go:270
    // findOrCreateQueryCheckerLocked returns an idle query checker or creates one
    // in the first empty slot. The semaphore guarantees at least one slot is
    // available. Must be called with p.mu held.
    fn find_or_create_query_checker_locked(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        st: &mut CheckerPoolState<'db>,
        access: Access,
    ) -> usize {
        // Prefer an existing idle checker.
        for (i, slot) in st.checkers.iter().enumerate().skip(1) {
            if matches!(slot, Slot::Idle(_)) {
                return i;
            }
        }
        // Create in the first empty slot.
        for (i, element) in st.checkers.iter_mut().enumerate().skip(1) {
            if matches!(element, Slot::Vacant) {
                (self.log)(&format!("checkerpool: Creating query checker {i}"));
                *element = Slot::Idle(self.new_pooled_checker(db, false, access));
                return i;
            }
        }
        panic!("checkerpool: no available query slot despite holding semaphore token");
    }

    // checkerpool.go:289
    fn get_persistent_checker(&self, db: tsrs_compiler::ProgramDb<'db>) -> Checkout<'db> {
        self.persistent_sem.acquire();
        let mut st = self.mu.lock().unwrap();

        if matches!(st.persistent_checker, Slot::Vacant) {
            (self.log)("checkerpool: Creating persistent checker");
            // Pinned: API clients keep handles to its types and symbols across requests.
            st.persistent_checker = Slot::Idle(self.new_pooled_checker(db, true, Access::Retained));
        }
        let checker = st.persistent_checker.checkout();
        drop(st);

        let (region_scope, owner) = self.enter_checker_region(None, checker.owner_id());
        let pool = self.self_ref.upgrade().expect("checker pool active");
        Checkout::new(checker, move |mut checker| {
            drop(region_scope);
            // A retained context can release its last pool lease here.
            // Do this before acquiring the pool mutex, including on unwind.
            let canceled = checker.run(|c| {
                c.finish_request();
                c.was_canceled()
            });
            let _owner = owner;
            let mut st = pool.mu.lock().unwrap();
            st.persistent_checker.checkin(checker);
            if canceled {
                // A canceled checker panics on reuse. The next acquisition creates a fresh instance.
                (pool.log)("checkerpool: Persistent checker was canceled, disposing");
                let old = st.persistent_checker.take_idle().unwrap();
                drop(st);
                pool.dispose_checker(old);
            } else {
                drop(st);
            }
            pool.persistent_sem.release();
        })
    }

    // checkerpool.go:319 (ctx: the holder's context, for its lease)
    fn create_release(
        &self,
        ctx: &Context,
        st: &mut CheckerPoolState<'db>,
        request_id: &str,
        index: usize,
        access: Access,
    ) -> Checkout<'db> {
        // An earlier query could not return semantic handles. A direct
        // client can keep them for the program lifetime. Replace that idle
        // slot once, preserving its affinities and accumulated diagnostics.
        let retired = if access == Access::Retained
            && matches!(st.checkers[index], Slot::Idle(Live::Scoped(_)))
        {
            let db = self.live_owner().db;
            let old = st.checkers[index].take_idle();
            st.checkers[index] = Slot::Idle(self.new_pooled_checker(db, false, access));
            st.global_diag_checker_count[index] = 0;
            old
        } else {
            None
        };
        let checker = st.checkers[index].checkout();
        let (region_scope, owner) = match &checker {
            Live::Scoped(_) => (None, self.live_owner()),
            Live::Retained(c) => {
                let (scope, owner) = self.enter_checker_region(Some(ctx), c.owner_id());
                (Some(scope), owner)
            }
        };
        let request_id = request_id.to_string();
        let pool = self.self_ref.upgrade().expect("checker pool active");
        Checkout::new(checker, move |mut checker| {
            drop(region_scope);
            // A retained context can release its last pool lease here.
            // Do this before acquiring the pool mutex, including on unwind.
            let (was_canceled, globals) = checker.run(|c| {
                c.finish_request();
                let canceled = c.was_canceled();
                // Query checkers can produce incidental errors while serializing types.
                let globals = (index == 0 && !canceled).then(|| c.get_global_diagnostics());
                (canceled, globals)
            });
            let _owner = owner;
            if let Some(old) = retired {
                pool.dispose_checker(old);
            }
            let mut st = pool.mu.lock().unwrap();
            st.checkers[index].checkin(checker);
            if was_canceled {
                (pool.log)(&format!(
                    "checkerpool: Checker {} for request {} was canceled, disposing",
                    index,
                    hold_tag(&request_id)
                ));
                let old = Self::dispose_checker_locked(&mut st, index);
                drop(st);
                pool.dispose_checker(old);
            } else {
                if let Some(globals) = globals {
                    Self::merge_global_diagnostics_from_checker_locked(&mut st, index, globals);
                }
                st.last_released[index] = Some(Instant::now());
                if !st.discarded {
                    pool.schedule_cleanup_locked(&mut st);
                }
                drop(st);
            }

            // Unlock before waking anyone waiting on this semaphore.
            if index == 0 {
                pool.diag_sem.release();
            } else {
                pool.query_sem.release();
            }
        })
    }

    // checkerpool.go:361
    // registerRequestCleanup uses context.AfterFunc to delete the request
    // association when the request context is done. This prevents the map
    // from growing unboundedly with completed request IDs.
    // Must be called with p.mu held; the cleanup runs asynchronously.
    fn register_request_cleanup(&self, ctx: &Context, request_id: &str) {
        let p = Weak::clone(&self.self_ref);
        let request_id = request_id.to_string();
        let remove = self.workers.register(move || {
            if let Some(p) = p.upgrade() {
                p.mu.lock().unwrap().request_associations.remove(&request_id);
            }
        });
        ctx.after_func(move || remove.notify());
    }

    // checkerpool.go:373
    // scheduleCleanupLocked resets (or starts) the cleanup timer so it fires at
    // the earliest pending checker-expiration deadline among all currently idle,
    // unheld checkers.
    // Must be called with p.mu held. Must NOT be called on discarded pools.
    fn schedule_cleanup_locked(&self, st: &mut CheckerPoolState<'db>) {
        let mut earliest_deadline: Option<Instant> = None;
        for i in 0..st.checkers.len() {
            let Some(last_released) = st.last_released[i] else {
                continue;
            };
            if !matches!(st.checkers[i], Slot::Idle(_)) {
                continue;
            }
            let deadline = last_released + self.opts.idle_timeout;
            if earliest_deadline.is_none_or(|earliest| deadline < earliest) {
                earliest_deadline = Some(deadline);
            }
        }
        let Some(earliest_deadline) = earliest_deadline else {
            // No idle checkers remain — stop the timer if it exists.
            if let Some(timer) = st.cleanup_timer.take() {
                timer.stop();
            }
            return;
        };
        let mut delay = earliest_deadline.saturating_duration_since(Instant::now());
        if delay.is_zero() {
            delay = Duration::from_millis(1);
        }
        if let Some(timer) = &st.cleanup_timer {
            timer.reset(delay);
        } else {
            let p = Weak::clone(&self.self_ref);
            st.cleanup_timer = Some(after_scoped(&self.workers, delay, move || {
                if let Some(p) = p.upgrade() {
                    p.cleanup_idle_checkers();
                }
            }));
        }
    }

    // checkerpool.go:405
    // cleanupIdleCheckers disposes checkers that have been idle for longer than
    // the idle timeout. The API checker is separate and never idle-cleaned.
    fn cleanup_idle_checkers(&self) {
        // Region hook: the program (and so the checkers' regions) must outlive the disposals below.
        let Some(_owner) = self.program.upgrade() else {
            return;
        };
        let mut st = self.mu.lock().unwrap();
        // The timer callback may already have been in flight when Discard() called
        // Stop() (which does not guarantee the callback won't run). Bail out without
        // rescheduling so a discarded pool doesn't keep itself alive via a new timer.
        if st.discarded {
            return;
        }
        let now = Instant::now();
        let mut disposed = Vec::new();
        for i in 0..st.checkers.len() {
            if !matches!(st.checkers[i], Slot::Idle(_)) {
                continue;
            }
            let Some(last_released) = st.last_released[i] else {
                continue;
            };
            let idle = now.duration_since(last_released);
            if idle >= self.opts.idle_timeout {
                (self.log)(&format!("checkerpool: Disposing idle checker {i} (idle {idle:?})"));
                disposed.push(Self::dispose_checker_locked(&mut st, i));
            }
        }
        // Reschedule for any remaining idle-but-not-yet-expired checkers.
        // scheduleCleanupLocked will Reset the existing timer rather than
        // creating a new one, avoiding goroutine leaks.
        self.schedule_cleanup_locked(&mut st);
        drop(st);
        for checker in disposed {
            self.dispose_checker(checker);
        }
    }

    // checkerpool.go:437
    // disposeCheckerLocked removes a checker from the pool and clears all associations
    // (file and request) that reference it. Must be called with p.mu held.
    // Region hook: returns the checker, for `dispose_checker` once p.mu is released.
    #[must_use]
    fn dispose_checker_locked(st: &mut CheckerPoolState<'db>, index: usize) -> Live<'db> {
        let old = st.checkers[index].take_idle().unwrap();
        st.global_diag_checker_count[index] = 0;
        st.last_released[index] = None;
        st.file_associations.retain(|_, idx| *idx != index);
        st.request_associations.retain(|_, idx| *idx != index);
        old
    }

    // checkerpool.go:458
    // mergeGlobalDiagnosticsFromCheckerLocked checks if the given checker has produced new global
    // diagnostics since the last time we looked, and if so merges them into the accumulated set.
    // Must be called with p.mu held.
    fn merge_global_diagnostics_from_checker_locked(
        st: &mut CheckerPoolState<'db>,
        index: usize,
        globals: Vec<P<'db, Diagnostic<'db>>>,
    ) {
        if globals.len() == st.global_diag_checker_count[index] {
            return;
        }
        st.global_diag_checker_count[index] = globals.len();
        let before = st.global_diag_accumulated.len();
        let mut all = std::mem::take(&mut st.global_diag_accumulated);
        all.extend(globals);
        st.global_diag_accumulated = accumulate_global_diagnostics(&all);
        if st.global_diag_accumulated.len() != before {
            st.global_diag_changed = true;
        }
    }

    // checkerpool.go:473
    // GetGlobalDiagnostics returns the global diagnostics accumulated from the dedicated
    // diagnostics checker across its instances during this pool's lifetime.
    pub fn get_global_diagnostics(&self) -> Vec<P<'db, Diagnostic<'db>>> {
        self.mu.lock().unwrap().global_diag_accumulated.clone()
    }

    // checkerpool.go:481
    // TakeNewGlobalDiagnostics reports whether new global diagnostics have been
    // accumulated since the last call, and resets the flag.
    pub(crate) fn take_new_global_diagnostics(&self) -> bool {
        let mut st = self.mu.lock().unwrap();
        std::mem::replace(&mut st.global_diag_changed, false)
    }

    // checkerpool.go:493
    // Discard signals that this pool's program has been replaced. The pool
    // remains functional but stops its idle-cleanup timer so that checkers
    // are not disposed until the pool is GC'd. The API checker is unaffected
    // since it is never idle-cleaned.
    pub fn discard(&self) {
        let mut st = self.mu.lock().unwrap();
        if st.discarded {
            return; // already discarded
        }
        (self.log)("checkerpool: Discarding pool, stopping idle cleanup");
        st.discarded = true;
        if let Some(timer) = st.cleanup_timer.take() {
            timer.stop();
        }
    }

    pub fn checker_id(&self, index: usize) -> Option<u32> {
        self.mu.lock().unwrap().checkers[index].id()
    }

    pub fn persistent_id(&self) -> Option<u32> {
        self.mu.lock().unwrap().persistent_checker.id()
    }

    pub fn opts(&self) -> CheckerPoolOptions {
        self.opts
    }

    pub fn query_sem_used(&self) -> usize {
        self.query_sem.state.lock().unwrap().used
    }

    // (checker regions, disposed checkers waiting for their leases, parked checkers)
    pub fn region_counts(&self) -> (usize, usize, usize) {
        let instances = self.instances.lock().unwrap();
        (
            instances.len(),
            instances.values().filter(|i| i.disposed.is_some()).count(),
            self.parked.lock().unwrap().len(),
        )
    }

    pub fn test_state<R>(&self, f: impl FnOnce(&CheckerPoolTestView<'db>) -> R) -> R {
        let st = self.mu.lock().unwrap();
        let view = CheckerPoolTestView {
            checkers: st.checkers.iter().map(|slot| slot.id().is_some()).collect(),
            file_associations: st.file_associations.clone(),
            request_associations: st.request_associations.clone(),
            has_cleanup_timer: st.cleanup_timer.is_some(),
            discarded: st.discarded,
            persistent: st.persistent_checker.id().is_some(),
        };
        f(&view)
    }
}

pub struct CheckerPoolTestView<'db> {
    pub checkers: Vec<bool>,
    pub file_associations: FxHashMap<P<'db, SourceFile<'db>>, usize>,
    pub request_associations: FxHashMap<String, usize>,
    pub has_cleanup_timer: bool,
    pub discarded: bool,
    pub persistent: bool,
}

impl<'db> CheckerPoolImpl<'db> {
    // Go drops the pool's reference and lets the GC reclaim the checker. Region hook: the checker and its region are
    // freed now if no lease is left, when the last lease ends otherwise, or with the pool if its data may be
    // referenced from longer-lived structures (see `parked`). Must NOT be called with p.mu held.
    fn dispose_checker(&self, checker: Live<'db>) {
        if let Live::Scoped(_) = checker {
            return;
        }
        let key = checker.owner_id();
        let mut instances = self.instances.lock().unwrap();
        let instance = instances.get_mut(&key).expect("disposed checker has no region");
        instance.disposed = Some(checker);
        if instance.leases > 0 {
            return;
        }
        let instance = instances.remove(&key).unwrap();
        drop(instances);
        self.free_or_park(key, instance);
    }
}
