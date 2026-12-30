// Port of execute/build/orchestrator.go, including watch mode (`tsc -b --watch`: `Watch` / `DoCycle`).
//
// Like Go, the build tasks run on `--builders` threads (default 4, 1 with --singleThreaded; `rangeTasks`; tsrs-only:
// `--fast` picks the default from the machine) that take projects from ScheduleOrder() by an atomic index and block
// on their upstream tasks' `done` signals, while the calling thread
// (Go: a reporter goroutine) waits on each task's `built` signal in Order() and prints its buffered output. The
// signals are Mutex + Condvar stand-ins for Go's closed channels (buildtask.rs closeSignal). Each task's state is
// Mutex/atomic; the shared host caches are Mutex-guarded.

use std::collections::hash_map::Entry;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{Diagnostic, new_compiler_diagnostic};
use tsrs_compiler::diagnosticwriter::{ErrorSummary, FormattingOptions, write_error_summary};
use tsrs_compiler::{CompilerHost, Context};
use tsrs_core::P;
use tsrs_core::collections::Set;
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_diagnostics as diagnostics;
use tsrs_tsoptions::ParsedBuildCommandLine;

use super::buildtask::{BuildTask, TaskResult, WatchTask};
use super::host::HostImpl;
use super::parsecache::ParseCache;
use crate::tsc::{
    self, CommandLineResult, CommandLineTesting, DiagnosticReporter, ExitStatus, Statistics,
    SystemRef, Writer, create_builder_status_reporter, create_diagnostic_reporter_with_writer,
};
use crate::watchmanager::{self, DirWatchSet, WatchManager};

// tsrs-only (`CheckerBudget`): the checker threads per core that the projects of a `-b --fast` build may have at once.
// Small projects never reach it: the default builders times a small project's checkers is the core count. With 24
// projects of 250 files (7 checkers each) on 8 cores it builds 2 at a time instead of 8: 3% more wall time than without
// it, and 30% less peak memory than Go's 4 x 4 instead of 53% more. On 16 cores, -13% wall time for +4% peak memory
// against Go's 4 x 4, instead of -17% for +48% (notes/perf-build-fast-defaults.md).
const FAST_BUILD_CHECKERS_PER_CORE: i64 = 2;

pub struct Options<'db> {
    pub sys: SystemRef<'static>,
    pub command: Arc<ParsedBuildCommandLine<'db>>,
    pub testing: Option<Arc<dyn CommandLineTesting>>,
}

#[derive(Default)]
pub struct OrchestratorResult<'db> {
    pub status: Option<ExitStatus>,
    pub errors: Option<Vec<P<'db, Diagnostic<'db>>>>,
    pub statistics: Statistics,
    pub files_to_delete: Option<Vec<String>>,
}

impl<'db> OrchestratorResult<'db> {
    pub(crate) fn status(&self) -> ExitStatus {
        self.status.unwrap_or(ExitStatus::Success)
    }

    // orchestrator.go:39
    fn report_with_files_to_delete(
        &mut self,
        db: tsrs_compiler::ProgramDb<'db>,
        o: &Orchestrator<'db>,
        report_files_to_delete: bool,
    ) {
        self.report(db, o, report_files_to_delete, ErrorSummary::default());
    }

    // orchestrator.go:43
    fn report(
        &mut self,
        db: tsrs_compiler::ProgramDb<'db>,
        o: &Orchestrator<'db>,
        report_files_to_delete: bool,
        mut summary: ErrorSummary,
    ) {
        match &o.watch_status_reporter {
            Some(watch_status_reporter) => {
                // The CLI also replays diagnostics from unchanged tasks
                // whose original source files have been released.
                let saved = o.watch_graph.as_ref().map_or(0, |g| {
                    // Relaxed: counted and reported on the same thread.
                    g.saved_errors.swap(0, Ordering::Relaxed)
                });
                watch_status_reporter
                    .report_error_count(saved + self.errors.as_ref().map_or(0, Vec::len));
            }
            None => {
                if let Some(options) = &o.summary_options {
                    if let Some(errors) = &self.errors {
                        summary.append(ErrorSummary::from_diagnostics(errors));
                    }
                    let mut out = Vec::new();
                    write_error_summary(&mut out, summary, options);
                    o.opts.sys.write(&tsrs_core::utf8::from_utf8_lossy(&out));
                }
            }
        }
        if report_files_to_delete && let Some(files_to_delete) = &self.files_to_delete {
            let mut file_list = String::new();
            for file in files_to_delete {
                let _ = write!(file_list, "\r\n * {file}");
            }
            o.create_builder_status_reporter(None)(new_compiler_diagnostic(
                db,
                &diagnostics::A_NON_DRY_BUILD_WOULD_DELETE_THE_FOLLOWING_FILES_COLON_0,
                &[&file_list],
            ));
        }
        let options = &o.opts.command.compiler_options;
        if !options.diagnostics.is_true() && !options.extended_diagnostics.is_true() {
            return;
        }
        self.statistics.set_total_time(o.opts.sys.since_start());
        let sys = &o.opts.sys;
        self.statistics.report(&|t: &str| sys.write(t), o.opts.testing.as_deref());
    }
}

pub struct Orchestrator<'db> {
    pub(crate) opts: Options<'db>,
    pub(crate) compare_paths_options: ComparePathsOptions,
    pub(crate) host: Arc<HostImpl<'db>>,

    // contentMapperHost transforms content-mapped files; it is created once per build session (when
    // enabled) and shared across all projects so mapper processes are consolidated. It closes itself when
    // the session context is cancelled (see contentmapper.New).
    // (Here `start_worker` closes it when the session ends.)
    pub(crate) content_mapper_host: Mutex<Option<Arc<dyn tsrs_contentmapper::Host>>>,

    // order generation result
    pub tasks: Mutex<FxHashMap<Path, Arc<BuildTask<'db>>>>,
    pub order: Mutex<Vec<String>>,
    errors: Mutex<Vec<P<'db, Diagnostic<'db>>>>,
    graph_generated: AtomicBool,
    // Set when a builder thread panicked (see range_tasks).
    pub(crate) aborted: AtomicBool,
    api_mode: bool,
    // Only the command-line entry point consumes diagnostics before returning. Public callers of
    // `build_for_api` can keep the raw diagnostics for the lifetime of the program graph.
    one_shot_cli: bool,
    // API clean existence answers, kept until the next build (which uses a fresh orchestrator): Go's `Clean` asks
    // the orchestrator's cachedvfs, which only `Build`'s recheck clears, so a later clean reuses them.
    api_clean_exists: Mutex<FxHashMap<String, bool>>,

    summary_options: Option<FormattingOptions>,
    // Watch mode: the status lines ("Found N errors. Watching for file changes.") and the directory watches.
    watch_status_reporter: Option<tsc::WatchStatusReporter<'db>>,
    wm: Arc<WatchManager>,
    watch_graph: Option<WatchGraph>,
    // The worker drops replaced watch programs and finished CLI programs after reporting.
    pub(crate) freer: crate::watchmem::Freer<'db>,
    // tsrs-only, watch mode: the background computation of the tasks' placeholder signatures (`start_signature_job`).
    signature_job: Mutex<Option<(tsrs_core::context::CancelFunc, std::sync::mpsc::Receiver<()>)>>,

    // order sorted by dependency depth, to reduce how often builders block on upstream projects
    schedule_order: Mutex<Vec<String>>,
    // tsrs-only (`directory_change_matters`).
    wanted_watch_dirs: Mutex<FxHashSet<Path>>,
    // tsrs-only (`cached_realpath`): the real paths of the build info's files, kept across cycles.
    realpaths: Mutex<FxHashMap<String, String>>,
    // tsrs-only (`reserve_checkers`): decided at the first build, after the API has set `api_mode`.
    checker_budget: OnceLock<Option<CheckerBudget>>,
}

/// tsrs-only: how many checker threads the projects being built may have at once, under `-b --fast` with neither
/// `--builders` nor `--checkers`. A builder reserves its project's checkers before compiling it and returns them when
/// the project is done. Small projects never wait: the default builders times a small project's checkers is the core
/// count. A graph of large projects, each of which gets the checkers a single program would
/// (checkerpool.rs `fast_build_checkers`), builds fewer of them at once instead of putting a machine-sized pool on every
/// builder. The budget only decides when a project starts; its checker count, and so its output, comes from its size.
struct CheckerBudget {
    parallelism: i64,
    free: Mutex<usize>,
    returned: std::sync::Condvar,
    capacity: usize,
}

/// Checkers reserved from a `CheckerBudget`, returned on drop (also when the build unwinds).
pub(crate) struct CheckerReservation<'a> {
    budget: &'a CheckerBudget,
    checkers: usize,
}

impl CheckerBudget {
    fn reserve(&self, checkers: usize) -> CheckerReservation<'_> {
        let checkers = checkers.clamp(1, self.capacity);
        let mut free = self.free.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while *free < checkers {
            free = self.returned.wait(free).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *free -= checkers;
        CheckerReservation { budget: self, checkers }
    }
}

impl Drop for CheckerReservation<'_> {
    fn drop(&mut self) {
        *self.budget.free.lock().unwrap_or_else(std::sync::PoisonError::into_inner) +=
            self.checkers;
        self.budget.returned.notify_all();
    }
}

impl<'db> Orchestrator<'db> {
    pub(crate) fn host(&self) -> &HostImpl<'db> {
        &self.host
    }

    // orchestrator.go:94 and `relativePath` (:98): the absolute name when the relative path would start with a root.
    pub(crate) fn relative_file_name(&self, file_name: &str) -> String {
        tspath::relative_path_from_path(
            &self.compare_paths_options.current_directory,
            file_name,
            self.compare_paths_options.use_case_sensitive_file_names,
        )
        .unwrap_or_else(|| file_name.to_string())
    }

    // orchestrator.go:98
    pub fn to_path(&self, file_name: &str) -> Path {
        tspath::to_path(
            file_name,
            &self.compare_paths_options.current_directory,
            self.compare_paths_options.use_case_sensitive_file_names,
        )
    }

    // Only Go tests call it (graph_test.go), and those are not ported.
    pub fn order(&self) -> Vec<String> {
        self.order.lock().unwrap().clone()
    }

    // ScheduleOrder is the order in which builders pick up projects: Order() stably sorted by dependency depth.
    fn schedule_order(&self) -> Vec<String> {
        self.schedule_order.lock().unwrap().clone()
    }

    // orchestrator.go:127. Empty when ctx is cancelled (Go returns nil).
    pub fn compute_schedule_order(&self, ctx: &Context, order: &[String]) -> Vec<String> {
        let mut entries: Vec<(String, usize)> = Vec::with_capacity(order.len());
        let mut depths: FxHashMap<Path, usize> = FxHashMap::default();
        for config in order {
            if ctx.is_canceled() {
                return Vec::new();
            }
            let path = self.to_path(config);
            let task = self.get_task(&path);
            let mut depth = 0;
            depth = task.up_stream.lock().unwrap().iter().fold(depth, |mut depth, upstream| {
                depth = depth.max(
                    depths.get(&self.to_path(&upstream.task.config)).copied().unwrap_or(0) + 1,
                );

                depth
            });
            depths.insert(path, depth);
            entries.push((config.clone(), depth));
        }
        entries.sort_by_key(|e| e.1);
        if ctx.is_canceled() {
            return Vec::new();
        }
        entries.into_iter().map(|e| e.0).collect()
    }

    // orchestrator.go:155
    // Only Go tests call it (graph_test.go), and those are not ported.

    // orchestrator.go:171
    fn resumed(&self) -> bool {
        self.watch_graph.as_ref().is_some_and(|graph| graph.resumed)
    }

    pub(super) fn count_saved_errors(&self, count: usize) {
        // Relaxed: accumulated by the report thread in build order.
        self.watch_graph.as_ref().unwrap().saved_errors.fetch_add(count, Ordering::Relaxed);
    }

    pub(crate) fn get_task(&self, path: &Path) -> Arc<BuildTask<'db>> {
        match self.tasks.lock().unwrap().get(path) {
            Some(task) => Arc::clone(task),
            None => panic!("No build task found for {}", path.as_str()),
        }
    }

    // orchestrator.go:185. Go queues every config on a work group; here each level of references is parsed in parallel
    // (`resolves_configs_in_parallel`) before the tasks of the next one are created.
    fn create_build_tasks(
        &self,
        ctx: &Context,
        old_tasks: Option<&FxHashMap<Path, Arc<BuildTask<'db>>>>,
        configs: &[String],
    ) {
        let mut level = configs.to_vec();
        while !level.is_empty() {
            let mut created: Vec<(String, Path, P<BuildTask>)> = Vec::with_capacity(level.len());
            for config in level {
                if ctx.is_canceled() {
                    return;
                }
                let path = self.to_path(&config);
                let mut tasks = self.tasks.lock().unwrap();
                let Entry::Vacant(entry) = tasks.entry(path.clone()) else {
                    continue;
                };
                let mut task = None;
                let mut build_info = None;
                if let Some(existing) = old_tasks.and_then(|old| old.get(&path)) {
                    if existing.dirty.load(Ordering::SeqCst) {
                        existing.close_content_mapper_project();
                        build_info = existing.take_build_info_entry();
                    } else {
                        // Reuse existing task if config is same
                        task = Some(*existing);
                    }
                }
                let task = task.unwrap_or_else(|| {
                    let task = P::new(BuildTask::new(config.clone(), old_tasks.is_none()));
                    task.pending.store(true, Ordering::SeqCst);
                    task.set_build_info_entry(build_info);
                    task
                });
                entry.insert(task);
                created.push((config, path, task));
            }
            let resolve = |(config, path, task): &(String, Path, P<BuildTask>)| {
                if ctx.is_canceled() {
                    return;
                }
                *task.resolved.lock().unwrap() =
                    self.host().get_resolved_project_reference(config, path.clone());
                task.up_stream.lock().unwrap().clear();
            };
            if created.len() > 1 && self.resolves_configs_in_parallel() {
                tsrs_compiler::worker_pool().scope(|scope| {
                    for created in &created {
                        scope.spawn(|_| resolve(created));
                    }
                });
            } else {
                created.iter().for_each(resolve);
            }
            if ctx.is_canceled() {
                return;
            }
            let path = self.to_path(config);
            let mut task = None;
            let mut build_info = None;
            if let Some(existing) = old_tasks.and_then(|old| old.get(&path)) {
                if existing.dirty.load(Ordering::SeqCst) {
                    existing.close_content_mapper_project();
                    build_info = existing.take_build_info_entry();
                } else {
                    // Reuse existing task if config is same
                    task = Some(Arc::clone(existing));
                }
            }
            let task = task.unwrap_or_else(|| {
                let mut task = BuildTask::new(config.clone(), old_tasks.is_none());
                *task.pending.get_mut() = true;
                if let Some(g) = &self.watch_graph
                    && let Some(saved) = g.previous.lock().unwrap().remove(&path)
                {
                    task.resume_watch(self.host.db, saved);
                } else {
                    task.set_build_info_entry(build_info);
                }
                Arc::new(task)
            });
            if self.tasks.lock().unwrap().contains_key(&path) {
                continue;
            }
            self.tasks.lock().unwrap().insert(path.clone(), Arc::clone(&task));
            *task.resolved.lock().unwrap() =
                self.host().get_resolved_project_reference(config, path);
            task.up_stream.lock().unwrap().clear();
            task.down_stream.lock().unwrap().clear();
            if let Some(resolved) = task.resolved_opt() {
                self.create_build_tasks(
                    ctx,
                    old_tasks,
                    resolved.resolved_project_reference_paths(),
                );
            }
        }
    }

    /// API builds allocate the configs in the calling thread's region (`enter_api_region`), so they parse them there.
    fn resolves_configs_in_parallel(&self) -> bool {
        !tsrs_core::NO_THREADS
            && !self.api_mode.load(Ordering::SeqCst)
            && !self.opts.command.compiler_options.single_threaded.is_true()
    }

    // orchestrator.go:227
    fn setup_build_task(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        config_name: &str,
        down_stream: Option<&Arc<BuildTask<'db>>>,
        in_circular_context: bool,
        completed: &mut Set<Path>,
        analyzing: &mut Set<Path>,
        circularity_stack: &mut Vec<String>,
    ) -> Option<Arc<BuildTask<'db>>> {
        if ctx.is_canceled() {
            return None;
        }
        let path = self.to_path(config_name);
        let task = self.get_task(&path);
        if !completed.has(&path) {
            if analyzing.has(&path) {
                if !in_circular_context {
                    self.errors.lock().unwrap().push(new_compiler_diagnostic(db,
                        &diagnostics::PROJECT_REFERENCES_MAY_NOT_FORM_A_CIRCULAR_GRAPH_CYCLE_DETECTED_COLON_0,
                        &[&circularity_stack.join("\n")],
                    ));
                }
                return None;
            }
            analyzing.add(path.clone());
            circularity_stack.push(config_name.to_string());
            if let Some(resolved) = task.resolved_opt() {
                for (index, sub_reference) in
                    resolved.resolved_project_reference_paths().iter().enumerate()
                {
                    if ctx.is_canceled() {
                        return None;
                    }
                    let upstream = self.setup_build_task(
                        db,
                        ctx,
                        sub_reference,
                        Some(&task),
                        in_circular_context || resolved.project_references()[index].circular,
                        completed,
                        analyzing,
                        circularity_stack,
                    );
                    if let Some(upstream) = upstream {
                        task.up_stream.lock().unwrap().push(super::buildtask::UpstreamTask {
                            task: upstream,
                            ref_index: index,
                        });
                    }
                }
            }
            circularity_stack.pop();
            completed.add(path);
            task.built.reset();
            task.done.reset();
            self.order.lock().unwrap().push(config_name.to_string());
        }
        if self.opts.command.compiler_options.watch.is_true()
            && let Some(down_stream) = down_stream
        {
            task.down_stream.lock().unwrap().push(Arc::downgrade(down_stream));
        }
        Some(task)
    }

    // orchestrator.go:284 GenerateGraph(ctx, nil)
    fn generate_graph(&self, db: tsrs_compiler::ProgramDb<'db>, ctx: &Context) {
        self.generate_graph_with(db, ctx, None);
    }

    // orchestrator.go:276 GenerateGraphReusingOldTasks
    fn generate_graph_reusing_old_tasks(&self, db: tsrs_compiler::ProgramDb<'db>, ctx: &Context) {
        let old = std::mem::take(&mut *self.tasks.lock().unwrap());
        self.order.lock().unwrap().clear();
        self.errors.lock().unwrap().clear();
        self.generate_graph_with(db, ctx, Some(&old));
    }

    // orchestrator.go:284
    fn generate_graph_with(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        old_tasks: Option<&FxHashMap<Path, Arc<BuildTask<'db>>>>,
    ) {
        self.graph_generated.store(false, Ordering::SeqCst);
        self.generate_graph_worker(db, ctx, old_tasks);
        // Go's deferred cleanup.
        if let Some(old_tasks) = old_tasks {
            // Each old task is closed on its own; the order does not matter.
            #[expect(
                clippy::iter_over_hash_type,
                reason = "closes each replaced task's content mapper project and frees its program; no output depends on the order"
            )]
            for (path, old_task) in old_tasks {
                if self
                    .tasks
                    .lock()
                    .unwrap()
                    .get(path)
                    .is_some_and(|task| Arc::ptr_eq(task, old_task))
                {
                    continue;
                }
                old_task.close_content_mapper_project();
                old_task.free_watch_program(self);
            }
        }
        if ctx.is_canceled() {
            // A partial graph must not be reused or built on a subsequent request.
            let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
            #[expect(
                clippy::iter_over_hash_type,
                reason = "closes each task's content mapper project; no output depends on the order"
            )]
            for task in tasks.values() {
                task.close_content_mapper_project();
            }
            self.order.lock().unwrap().clear();
            self.schedule_order.lock().unwrap().clear();
            self.errors.lock().unwrap().clear();
            self.graph_generated.store(false, Ordering::SeqCst);
        }
    }

    fn generate_graph_worker(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        old_tasks: Option<&FxHashMap<Path, Arc<BuildTask<'db>>>>,
    ) {
        if ctx.is_canceled() {
            return;
        }
        let projects = self.opts.command.resolved_project_paths().to_vec();
        // Parse all config files (Go: in parallel)
        self.create_build_tasks(ctx, old_tasks, &projects);
        if ctx.is_canceled() {
            return;
        }

        // Generate the graph
        let mut completed = Set::default();
        let mut analyzing = Set::default();
        let mut circularity_stack = Vec::new();
        for project in &projects {
            if ctx.is_canceled() {
                return;
            }
            self.setup_build_task(
                db,
                ctx,
                project,
                None,
                false,
                &mut completed,
                &mut analyzing,
                &mut circularity_stack,
            );
        }
        let order = self.order.lock().unwrap().clone();
        *self.schedule_order.lock().unwrap() = self.compute_schedule_order(ctx, &order);
        self.graph_generated.store(!ctx.is_canceled(), Ordering::SeqCst);
    }

    // orchestrator.go:396
    fn recheck_all_projects(&self, ctx: &Context, project: &str) {
        if !self.graph_generated.load(Ordering::SeqCst) || ctx.is_canceled() {
            return;
        }
        let Some(order) = self.get_build_order_for(project) else {
            return;
        };
        for config in &order {
            if ctx.is_canceled() {
                break;
            }
            let path = self.to_path(config);
            let task = self.get_task(&path);
            task.reset_status();
            task.reset_config(self, &path);
        }
        *self.host().m_times.write().unwrap() = Arc::default();
        self.reset_caches();
    }

    // orchestrator.go:506
    fn reset_caches(&self) {
        let h = self.host();
        h.cached_fs.clear_cache();
        *h.extended_config_cache.lock().unwrap() = Arc::new(tsc::ExtendedConfigCache::new(h.db));
        h.source_files.reset();
        h.config_times.lock().unwrap().clear();
    }

    // tsc -b entrypoint
    // orchestrator.go:340
    pub(crate) fn start(self: Arc<Self>, ctx: &Context) -> CommandLineResult<'db> {
        let db = self.host.db;
        let status = self.start_worker(db, ctx, "", false /*onlyReferences*/).status();
        // Under the test harness a watch session returns after the first build; the harness drives the cycles.
        let watcher = (self.opts.command.compiler_options.watch.is_true()
            && self.opts.testing.is_some()
            && !ctx.is_canceled())
        .then(|| Box::new(OrchestratorWatcher(self)) as Box<dyn tsc::Watcher<'db> + 'db>);
        CommandLineResult { status, watcher }
    }

    /// tsrs-only (Go's GC): whether each project's program is freed once the project is built (after formatting diagnostics).
    /// A CLI build that is not a watch session; the API frees its programs its own way, a watch session keeps each as
    /// the old state of the next cycle, and the test harness reads them at report time (`Testing::on_program`).
    pub(crate) fn frees_built_programs(&self) -> bool {
        self.one_shot_cli
    }

    pub(crate) fn uses_canonical_diagnostics(&self) -> bool {
        !self.api_mode
    }

    // orchestrator.go:295/301 `Build` / `BuildReferences` entrypoints for the API: one orchestrator per API
    // handle, rechecked (statuses, configs, mtimes, caches) on every call; unchanged tasks are reused.
    pub fn build_for_api(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        project: &str,
        only_references: bool,
    ) -> OrchestratorResult<'db> {
        self.recheck_all_projects(ctx, project);
        self.start_worker(db, ctx, project, only_references)
    }

    // orchestrator.go:415-493 `Clean` / `CleanReferences` entrypoints for the API.
    pub fn clean_for_api(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        project: &str,
        only_references: bool,
    ) -> OrchestratorResult<'db> {
        let cancelled =
            || OrchestratorResult { status: Some(ExitStatus::Cancelled), ..Default::default() };
        if ctx.is_canceled() {
            return cancelled();
        }
        if !self.graph_generated.load(Ordering::SeqCst) {
            self.generate_graph(db, ctx);
        }
        if ctx.is_canceled() {
            return cancelled();
        }
        let errors = self.errors.lock().unwrap().clone();
        if !errors.is_empty() {
            let mut result = OrchestratorResult {
                status: Some(ExitStatus::ProjectReferenceCycleOutputsSkipped),
                errors: Some(errors),
                ..Default::default()
            };
            result.report_with_files_to_delete(db, self, true);
            return result;
        }
        let Some(mut order) = self.get_build_order_for(project) else {
            return OrchestratorResult {
                status: Some(ExitStatus::InvalidProjectOutputsSkipped),
                ..Default::default()
            };
        };
        if only_references {
            order.pop();
        }
        let mut result = OrchestratorResult::default();
        result.statistics.projects = order.len();
        let dry = self.opts.command.build_options.dry.is_true();
        let report_diagnostic = self.create_diagnostic_reporter(None);
        let mut files_to_delete = Vec::new();
        for config in &order {
            if ctx.is_canceled() {
                break;
            }
            let task = self.get_task(&self.to_path(config));
            let Some(resolved) = task.resolved_opt() else {
                let diagnostic = task.missing_config_diagnostic(db);
                report_diagnostic(diagnostic);
                result.errors.get_or_insert_with(Vec::new).push(diagnostic);
                continue;
            };
            let inputs: Set<Path> = tsrs_core::collections::new_set_from_items(
                resolved.file_names().iter().map(|f| self.to_path(f)),
            );
            let outputs = resolved
                .get_output_file_names()
                .into_iter()
                .chain([resolved.get_build_info_file_name()]);
            let mut deleted = false;
            for output_file in outputs {
                // Go stops at the next output once ctx is cancelled (its build info call returns at once then).
                if ctx.is_canceled() {
                    break;
                }
                deleted = self.clean_project_output_for_api(
                    db,
                    ctx,
                    &output_file,
                    &inputs,
                    dry,
                    &mut files_to_delete,
                    &report_diagnostic,
                ) || deleted;
            }
            if deleted {
                task.reset_status();
                task.set_build_info_entry(None);
            }
        }
        if !files_to_delete.is_empty() {
            result.files_to_delete = Some(files_to_delete);
        }
        if ctx.is_canceled() {
            result.status = Some(ExitStatus::Cancelled);
        } else {
            result.report_with_files_to_delete(db, self, dry);
        }
        result
    }

    // orchestrator.go:530
    fn clean_project_output_for_api(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        output_file: &str,
        inputs: &Set<Path>,
        dry: bool,
        files_to_delete: &mut Vec<String>,
        report: &DiagnosticReporter<'db, 'db>,
    ) -> bool {
        // Existence is checked on the uncached system filesystem: this port's up-to-date checks may cache a
        // negative `file_exists` for an output that the build then writes, and the cache is only cleared by the
        // next recheck (Go's checks go through mtimes and do not populate that entry).
        let sys_fs = self.opts.sys.fs();
        let fs: &dyn tsrs_vfs::FS = &*sys_fs;
        if ctx.is_canceled() || output_file.is_empty() || inputs.has(&self.to_path(output_file)) {
            return false;
        }
        // Go caches the answer (cachedvfs) and `Clean` never clears it, so a file deleted by an earlier clean is
        // reported (and removed, a no-op) again by the next clean before a build, and one created in between is not.
        let exists = *self
            .api_clean_exists
            .lock()
            .unwrap()
            .entry(output_file.to_string())
            .or_insert_with(|| fs.file_exists(output_file));
        if !exists || ctx.is_canceled() {
            return false;
        }
        files_to_delete.push(output_file.to_string());
        if dry {
            return false;
        }
        if fs.remove(output_file).is_err() {
            report(new_compiler_diagnostic(
                db,
                &diagnostics::FAILED_TO_DELETE_FILE_0,
                &[&output_file],
            ));
            return false;
        }
        true
    }

    // orchestrator.go:356
    fn start_worker(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        project: &str,
        only_references: bool,
    ) -> OrchestratorResult<'db> {
        let cancelled =
            || OrchestratorResult { status: Some(ExitStatus::Cancelled), ..Default::default() };
        if ctx.is_canceled() {
            return cancelled();
        }
        let content_mapper_host = tsc::new_content_mapper_host(
            ctx,
            self.opts.sys.clone(),
            &self.opts.command.compiler_options,
        );
        self.content_mapper_host.lock().unwrap().clone_from(&content_mapper_host);
        // Go defers the host's Close unless this is a watch session under test. Outside tests a watch session runs its
        // cycles in `watch` below, so the host closes when the session ends; the harness runs the cycles after this
        // returns, so it keeps the host open.
        let watch = self.opts.command.compiler_options.watch.is_true();
        let close_host =
            if watch && self.opts.testing.is_some() { None } else { content_mapper_host };
        let _close_content_mapper_host =
            tsc::ContentMapperCloser { host: close_host, project: None };
        if !self.resumed()
            && let Some(watch_status_reporter) = &self.watch_status_reporter
        {
            watch_status_reporter.report(&diagnostics::STARTING_COMPILATION_IN_WATCH_MODE, &[]);
        }
        if self.resumed() {
            self.generate_graph_with(db, ctx, Some(&FxHashMap::default()));
            // A config edit can also remove projects.
            self.watch_graph.as_ref().unwrap().previous.lock().unwrap().clear();
        } else if self.graph_generated.load(Ordering::SeqCst) {
            self.generate_graph_reusing_old_tasks(db, ctx);
        } else {
            self.generate_graph(db, ctx);
        }
        if ctx.is_canceled() {
            return cancelled();
        }
        let Some(mut order) = self.get_build_order_for(project) else {
            return OrchestratorResult {
                status: Some(ExitStatus::InvalidProjectOutputsSkipped),
                ..Default::default()
            };
        };
        if only_references && self.errors.lock().unwrap().is_empty() {
            if project.is_empty() {
                return OrchestratorResult {
                    status: Some(ExitStatus::InvalidProjectOutputsSkipped),
                    ..Default::default()
                };
            }
            order.pop();
        }
        // tsrs-only (notes/mem-lazy-dts-members.md): cached declaration files are shared by all projects, so keep
        // their lists eager if any project checks them. Solution configs build no program. Forced members go to
        // the file graph (`LazyNodeList::force`), which outlives individual programs.
        if self.frees_built_programs()
            && tsrs_compiler::lazy_dts_allowed()
            && order.iter().all(|config| {
                self.get_task(&self.to_path(config)).resolved_opt().is_some_and(|resolved| {
                    (resolved.file_names().is_empty() && !resolved.project_references_is_nil())
                        || crate::execute::declaration_files_unchecked(resolved)
                })
            })
        {
            tsrs_compiler::enable_lazy_dts();
        }
        // tsrs-only (`queue_files_changed_since`): when the first build started.
        let build_started = std::time::SystemTime::now();
        // tsrs-only: a watch session reports its first build in `watch`, once the watches are started.
        let mut result = self.build_or_clean_order(db, ctx, &order, !watch);
        if watch && !ctx.is_canceled() {
            self.watch(db, ctx, build_started, &mut result);
        }
        if ctx.is_canceled() {
            result.status = Some(ExitStatus::Cancelled);
        }
        result
    }

    // orchestrator.go:426
    fn get_build_order_for(&self, project: &str) -> Option<Vec<String>> {
        fn add_project_and_references<'db>(
            o: &Orchestrator<'db>,
            projects: &mut Set<Path>,
            task: &BuildTask<'db>,
        ) {
            let path = o.to_path(&task.config);
            if projects.has(&path) {
                return;
            }
            projects.add(path);
            for upstream in task.up_stream.lock().unwrap().iter() {
                add_project_and_references(o, projects, &upstream.task);
            }
        }

        if project.is_empty() {
            return Some(self.order.lock().unwrap().clone());
        }

        let config = tsrs_core::resolve_config_file_name_of_project_reference(
            &tspath::resolve_path(self.opts.sys.get_current_directory(), &[project]),
        );
        let target = Arc::clone(self.tasks.lock().unwrap().get(&self.to_path(&config))?);

        let mut projects: Set<Path> = Set::default();
        add_project_and_references(self, &mut projects, &target);

        let order: Vec<String> = self
            .order
            .lock()
            .unwrap()
            .iter()
            .filter(|config| projects.has(&self.to_path(config)))
            .cloned()
            .collect();
        Some(order)
    }

    // orchestrator.go:960 (`report`: tsrs-only, see `watch`)
    fn build_or_clean_order(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        order: &[String],
        report: bool,
    ) -> OrchestratorResult<'db> {
        if ctx.is_canceled() {
            return OrchestratorResult {
                status: Some(ExitStatus::Cancelled),
                ..Default::default()
            };
        }
        let build_options = &self.opts.command.build_options;
        if !build_options.clean.is_true() && build_options.verbose.is_true() {
            let mut project_list = String::new();
            for project in order {
                let _ = write!(project_list, "\r\n    * {}", self.relative_file_name(project));
            }
            self.create_builder_status_reporter(None)(new_compiler_diagnostic(
                db,
                &diagnostics::PROJECTS_IN_THIS_BUILD_COLON_0,
                &[&project_list],
            ));
        }
        let mut build_result = OrchestratorResult::default();
        let mut summary = ErrorSummary::default();
        // A single-project watch has no builders to overlap. Keep its
        // allocations on the watch thread across edits. A partial rebuild
        // of a larger solution still needs the dependency scheduler.
        let single_watch =
            self.watch_graph.is_some() && order.len() == 1 && self.order.lock().unwrap().len() == 1;
        if (self.api_mode || tsrs_core::NO_THREADS || single_watch)
            && self.errors.lock().unwrap().is_empty()
        {
            // Build all projects first, then report in dependency order.
            build_result.statistics.projects = order.len();
            for config in order {
                let path = self.to_path(config);
                let task = self.get_task(&path);
                self.build_or_clean_project(db, ctx, &task, &path);
            }
            for config in order {
                let path = self.to_path(config);
                let task = self.get_task(&path);
                self.report_task(ctx, &task, &path, &mut build_result, &mut summary);
            }
        } else if self.errors.lock().unwrap().is_empty() {
            build_result.statistics.projects = order.len();
            let schedule_order = if order.len() == self.order.lock().unwrap().len() {
                self.schedule_order()
            } else {
                self.compute_schedule_order(ctx, order)
            };
            if ctx.is_canceled() {
                build_result.status = Some(ExitStatus::Cancelled);
                return build_result;
            }
            // A cancellation releases the builders waiting on upstream tasks (`BuildTask::wait_on_upstream`).
            let signals = self.task_signals();
            let wake_waiters = ctx.after_func(move || {
                for signal in signals {
                    signal.wake();
                }
            });
            // Builders pick up selected projects in dependency-depth order; reporting preserves the selected build order.
            // (Go: a reporter goroutine; here the calling thread, while rangeTasks runs the builders on their own threads).
            let mut aborted_report = false;
            std::thread::scope(|scope| {
                let builders = scope.spawn(|| {
                    self.range_tasks(&schedule_order, &|path, task| {
                        self.build_or_clean_project(db, ctx, task, path);
                    });
                });
                for config in order {
                    let path = self.to_path(config);
                    let task = self.get_task(&path);
                    if !task.built.wait(&self.aborted) {
                        aborted_report = true;
                        break;
                    }
                    self.report_task(ctx, &task, &path, &mut build_result, &mut summary);
                }
                if let Err(panic) = builders.join() {
                    std::panic::resume_unwind(panic);
                }
            });
            wake_waiters.stop();
            assert!(!aborted_report, "build aborted");
        } else {
            // Circularity errors prevent any project from being built
            build_result.status = Some(ExitStatus::ProjectReferenceCycleOutputsSkipped);
            let report_diagnostic = self.create_diagnostic_reporter(None);
            for &err in self.errors.lock().unwrap().iter() {
                report_diagnostic(err);
            }
            build_result.errors = Some(self.errors.lock().unwrap().clone());
        }
        if ctx.is_canceled() {
            build_result.status = Some(ExitStatus::Cancelled);
        } else if report {
            build_result.report(db, self, true, summary);
        }
        build_result
    }

    // orchestrator.go:995: a built task is reported unless ctx is cancelled, when its result is dropped instead.
    fn report_task(
        &self,
        ctx: &Context,
        task: &BuildTask<'db>,
        path: &Path,
        build_result: &mut OrchestratorResult<'db>,
        summary: &mut ErrorSummary,
    ) {
        if ctx.is_canceled() {
            *task.result.lock().unwrap() = None;
        } else {
            task.report(self, path, build_result, summary);
        }
    }

    /// tsrs-only: whether this build sizes its builders, each project's checkers and the `CheckerBudget` from the
    /// machine: `--fast` without `--builders`, `--checkers` or `--singleThreaded`, outside the API. Giving either count
    /// turns all three off, so the other keeps Go's 4 and no budget applies.
    pub(crate) fn fast_build_sizing(&self) -> bool {
        let options = &self.opts.command;
        tsrs_core::fast::enabled()
            && !self.api_mode
            && !options.compiler_options.single_threaded.is_true()
            && options.compiler_options.checkers.is_none()
            && options.build_options.builders.is_none()
    }

    /// How many projects build at once (`rangeTasks`): `--builders`, default 4 (`fast_build_sizing`: from the
    /// machine, `checkerpool::fast_build_builders`), one with `--singleThreaded`.
    pub fn builder_count(&self) -> usize {
        if self.api_mode || self.opts.command.compiler_options.single_threaded.is_true() {
            1
        } else if let Some(builders) = self.opts.command.build_options.builders {
            builders as usize
        } else if self.fast_build_sizing() {
            tsrs_compiler::checkerpool::fast_build_builders(tsrs_core::cores::available() as i64)
                as usize
        } else {
            4
        }
    }

    /// tsrs-only (`CheckerBudget`): waits until the checkers `project` will get fit in the build's budget, if it has one,
    /// and reserves them. `root_files` stands in for its type-checked files, which are known only once its program is.
    pub(crate) fn reserve_checkers(
        &self,
        project: &tsrs_core::CompilerOptions,
        root_files: usize,
    ) -> Option<CheckerReservation<'_>> {
        let budget = self
            .checker_budget
            .get_or_init(|| {
                self.fast_build_sizing().then(|| {
                    let parallelism = tsrs_core::cores::available() as i64;
                    let capacity = (FAST_BUILD_CHECKERS_PER_CORE * parallelism) as usize;
                    CheckerBudget {
                        parallelism,
                        free: Mutex::new(capacity),
                        returned: std::sync::Condvar::new(),
                        capacity,
                    }
                })
            })
            .as_ref()?;
        let checkers = project.checkers.unwrap_or_else(|| {
            tsrs_compiler::checkerpool::fast_build_checkers(budget.parallelism, root_files as i64)
        });
        Some(budget.reserve(checkers.max(1) as usize))
    }

    // orchestrator.go:925
    pub fn range_tasks(&self, order: &[String], f: &(dyn Fn(&Path, &BuildTask<'db>) + Sync)) {
        let num_routines = self.builder_count();
        // TSRS_MEM_SPLIT: with programs built at once, only the report at exit runs, without the allocator walk.
        if num_routines > 1 {
            tsrs_core::memsplit::set_concurrent_programs(true);
        }

        let current_task_index = std::sync::atomic::AtomicUsize::new(0);
        let get_next_task = || -> Option<(Path, Arc<BuildTask<'db>>)> {
            let index = current_task_index.fetch_add(1, Ordering::SeqCst);
            let config = order.get(index)?;
            let path = self.to_path(config);
            let task = self.get_task(&path);
            Some((path, task))
        };
        let run_task = || {
            while let Some((path, task)) = get_next_task() {
                f(&path, &task);
            }
        };

        // Go's goroutines grow their stacks; checking and binding recurse deeply (main.rs runs on 512 MB too).
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..num_routines)
                .map(|i| {
                    std::thread::Builder::new()
                        .name(format!("builder-{i}"))
                        .stack_size(512 << 20)
                        .spawn_scoped(scope, || {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(run_task));
                            if result.is_err() {
                                self.abort();
                            }
                            result
                        })
                        .unwrap()
                })
                .collect();
            for handle in handles {
                if let Err(panic) | Ok(Err(panic)) = handle.join() {
                    std::panic::resume_unwind(panic);
                }
            }
        });
    }

    // Wakes the builders waiting on an upstream task's `done` (they check the context and the abort flag).
    fn task_signals(&self) -> Vec<Arc<super::buildtask::CloseSignal>> {
        self.tasks.lock().unwrap().values().map(|task| Arc::clone(&task.done)).collect()
    }

    // A builder panicked: release every waiter so the panic surfaces instead of a hang.
    fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
        #[expect(
            clippy::iter_over_hash_type,
            reason = "wakes every waiter; the order does not matter"
        )]
        for task in self.tasks.lock().unwrap().values() {
            task.done.wake();
            task.built.wake();
        }
    }

    // orchestrator.go:1061
    fn build_or_clean_project(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        task: &BuildTask<'db>,
        path: &Path,
    ) {
        let builder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        *task.result.lock().unwrap() = Some(TaskResult::new(builder));
        let report_status = self.create_builder_status_reporter(Some(task));
        let diagnostic_reporter = self.create_diagnostic_reporter(Some(task));
        {
            let mut result = task.result.lock().unwrap();
            let result = result.as_mut().unwrap();
            result.report_status = Some(report_status);
            result.diagnostic_reporter = Some(diagnostic_reporter);
        }
        if self.opts.command.build_options.clean.is_true() {
            task.clean_project(db, ctx, self, path);
        } else {
            task.build_project(db, ctx, self, path);
            if self.frees_built_programs() {
                task.finish_diagnostics(self.summary_options.is_some());
            }
        }
        if self.opts.testing.is_none() {
            // The program is only needed by Testing.OnProgram at report time; drop it now so a task
            // that has finished but is not yet reported does not keep its program alive.
            let program = task.result.lock().unwrap().as_mut().unwrap().program.take();
            if self.frees_built_programs() && program.is_some() {
                // Bound the backlog when builders outpace the free thread.
                self.freer.run_bounded(4, move || drop(program));
            }
            // Watch tasks keep a version for reuse. Other builds can release
            // the program as soon as the last reference is dropped.
        }
        task.built.close();
    }

    // orchestrator.go:101
    fn resolve_build_info_file_name(&self, file_name: &str, build_info_dir: &str) -> String {
        if tsrs_incremental::is_build_info_file_name_default_library(file_name) {
            return tspath::combine_paths(
                CompilerHost::default_library_path(self.host()),
                &[file_name],
            );
        }
        tspath::get_normalized_absolute_path(file_name, build_info_dir)
    }

    // orchestrator.go:555 Watch
    fn watch(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        build_started: std::time::SystemTime,
        first_build: &mut OrchestratorResult<'db>,
    ) {
        {
            let mut state = self.wm.lock();
            if self.opts.testing.is_none() && !self.resumed() {
                if self
                    .opts
                    .sys
                    .get_environment_variable("TS_WATCH_DEBUG")
                    .is_some_and(|v| !v.is_empty())
                {
                    let sys = self.opts.sys.clone();
                    self.wm.set_debug_log(Arc::new(move |t: &str| sys.write(t)));
                }
                self.wm.ensure_default_backend(&mut state);
            }
            self.update_watch();
            self.reconcile(&mut state);
            self.reset_caches();
        }
        if self.opts.testing.is_none() && !self.resumed() {
            self.queue_files_changed_since(build_started);
        }
        // tsrs-only: Go reports the first build before `Watch` starts the watches (`buildOrCleanOrder`), so a file
        // saved as soon as "Watching for file changes." is printed can be missed; here it would also be queued by
        // `queue_files_changed_since`, and its event, which arrives ~12 ms later on macOS, would run a second cycle.
        // As in `--watch` (watcher.go `doBuild`), the status line comes once the watches are started, after any
        // error starting them.
        first_build.report_with_files_to_delete(db, self, true);
        if self.opts.testing.is_none() {
            self.freer.after_cycle();
        }
        self.start_signature_job();
        if self.opts.testing.is_none() {
            let mut budget = self.watch_graph.as_ref().map(|g| g.budget.clone());
            if let Some(b) = &mut budget {
                b.start();
            }
            self.wm.run_until(ctx, |ctx| {
                let full = budget.as_ref().is_some_and(crate::watchmem::Budget::full);
                if self.cycle(db, ctx, full) {
                    budget.as_ref().unwrap().report_replacement(&self.wm);
                    // Relaxed: read by this same driver after the watch loop returns.
                    self.watch_graph.as_ref().unwrap().replace.store(true, Ordering::Relaxed);
                    return true;
                }
                self.freer.after_cycle();
                false
            });
            self.stop_signature_job();
        }
    }

    // tsrs-only: the watches start after the first build, so a file saved while that build ran (after it was read)
    // has no event; Go misses the edit until the next save (tsgo too). A program file modified since the build
    // started is queued as a change, and the first cycle checks it again. One stat per source file, once.
    fn queue_files_changed_since(&self, build_started: std::time::SystemTime) {
        // Not the host's cached file system: the first cycle must not see these stats.
        let fs = self.opts.sys.fs();
        let order = self.order.lock().unwrap().clone();
        let tasks: Vec<Arc<BuildTask<'db>>> =
            order.iter().map(|config| self.get_task(&self.to_path(config))).collect();
        // The build wrote the outputs a downstream project reads (a reference's declarations): not edits.
        let outputs: FxHashSet<Path> = tasks
            .iter()
            .filter_map(|task| task.resolved_opt())
            .flat_map(|resolved| resolved.get_output_file_names())
            .map(|f| self.to_path(&f))
            .collect();
        let mut changed: Vec<String> = Vec::new();
        for task in &tasks {
            let Some(program) = task.watch_program() else {
                continue;
            };
            changed.extend(
                program
                    .get_source_files()
                    .iter()
                    .filter(|file| !outputs.contains(file.path()))
                    .map(|file| file.file_name())
                    .filter(|file_name| {
                        fs.stat(file_name)
                            .and_then(|s| s.mod_time())
                            .is_some_and(|m| m > build_started)
                    })
                    .map(str::to_string),
            );
        }
        if !changed.is_empty() {
            changed.sort();
            changed.dedup();
            self.wm.debug(|| {
                format!(
                    "[watch] {} file(s) changed during the build: {}\n",
                    changed.len(),
                    changed.join(", ")
                )
            });
            self.wm.queue_changes(changed);
        }
    }

    fn reconcile(&self, state: &mut watchmanager::WatchState) {
        let desired_dirs = self.compute_desired_watches();
        if let Err(err) = self.wm.reconcile_watches(state, &desired_dirs) {
            self.opts.sys.write(&format!("{}\n", err.message()));
            // Mark overflow so the next event triggers a full rebuild
            self.wm.force_overflow();
        }
    }

    // orchestrator.go:498
    fn update_watch(&self) {
        let old_cache = std::mem::take(&mut *self.host().m_times.write().unwrap());
        let order = self.order.lock().unwrap().clone();
        for config in order {
            self.get_task(&self.to_path(&config)).update_watch(self, &old_cache);
        }
    }

    // orchestrator.go:894 DoCycle
    fn do_cycle(&self, db: tsrs_compiler::ProgramDb<'db>, ctx: &Context) {
        self.cycle(db, ctx, false);
    }

    fn cycle(&self, db: tsrs_compiler::ProgramDb<'db>, ctx: &Context, replace: bool) -> bool {
        let mut state = self.wm.lock();
        if ctx.is_canceled() {
            return false;
        }
        let (changed_paths, overflow) = self.wm.drain_events();
        // tsrs-only: whatever the cached file system holds predates the events (`get_watch_source_file` reuses a file
        // whose modification time it finds unchanged).
        self.host().cached_fs.clear_cache();
        if changed_paths.is_empty() && !overflow {
            self.wm.debug(|| "[watch] DoCycle: no events, skipping\n".to_string());
            return false;
        }
        let changed_files: FxHashSet<Path> =
            changed_paths.keys().map(|p| self.to_path(p)).collect();
        self.host().reread_watch_source_files(&changed_files, overflow);
        self.stop_signature_job();
        if self.build_changes(db, ctx, &mut state, &changed_paths, overflow, replace) {
            return true;
        }
        if !ctx.is_canceled() {
            self.start_signature_job();
        }
        false
    }

    fn build_changes(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        state: &mut watchmanager::WatchState,
        changed_paths: &FxHashMap<String, tsrs_fswatch::EventKind>,
        overflow: bool,
        replace: bool,
    ) -> bool {
        self.invalidate_realpaths(changed_paths, overflow);
        let mut needs_config_update = false;
        let mut needs_update = false;
        if overflow {
            // Overflow: reset all tasks to force a full rebuild.
            let order = self.order.lock().unwrap().clone();
            for config in order {
                let path = self.to_path(&config);
                let task = self.get_task(&path);
                task.reset_config(self, &path);
                task.set_watch_changes(None);
                task.forget_unbuilt_watch_changes();
                task.built.reset();
                task.done.reset();
            }
            needs_config_update = true;
            needs_update = true;
        } else {
            self.check_tasks_for_event_changes(
                db,
                state,
                changed_paths,
                &mut needs_config_update,
                &mut needs_update,
            );
        }
        if !needs_update {
            self.reset_caches();
            return false;
        }
        if let Some(watch_status_reporter) = &self.watch_status_reporter {
            watch_status_reporter
                .report(&diagnostics::FILE_CHANGE_DETECTED_STARTING_INCREMENTAL_COMPILATION, &[]);
        }
        if replace {
            return true;
        }
        if needs_config_update {
            self.generate_graph_reusing_old_tasks(db, ctx);
        }
        if ctx.is_canceled() {
            return false;
        }
        let order = self.order.lock().unwrap().clone();
        self.build_or_clean_order(db, ctx, &order, true);
        if ctx.is_canceled() {
            return false;
        }
        self.update_watch();
        self.reconcile(state);
        self.reset_caches();
        false
    }

    // tsrs-only: `--watch`'s signature job (watcher.rs `start_signature_job`) over each task's incremental program,
    // which the task keeps for its next build. Without it, the first edit of a file rechecks everything in its project
    // that imports it. The next cycle cancels the job and waits for the chunk in progress before any task builds, so
    // the programs the job reads stay unchanged and alive while it runs.
    fn start_signature_job(&self) {
        let order = self.order.lock().unwrap().clone();
        let programs: Vec<Arc<tsrs_incremental::Program<'db>>> = order
            .iter()
            .filter_map(|config| self.get_task(&self.to_path(config)).watch_incremental_program())
            .filter(|program| program.program.is_some())
            .collect();
        if let Some(testing) = &self.opts.testing {
            if testing.run_signature_job() {
                for program in programs {
                    program.compute_placeholder_signatures(
                        &tsrs_compiler::Context::default(),
                        crate::watcher::SIGNATURE_JOB_CHUNK,
                    );
                }
            }
            return;
        }
        if programs.is_empty() {
            return;
        }
        let (ctx, cancel) = tsrs_compiler::Context::default().with_cancel();
        let wm = Arc::clone(&self.wm);
        let job = self.freer.signatures(move || {
            let start = std::time::Instant::now();
            let mut stored = 0;
            for program in programs {
                stored += program
                    .compute_placeholder_signatures(&ctx, crate::watcher::SIGNATURE_JOB_CHUNK);
            }
            let state = if ctx.err().is_some() { "canceled" } else { "done" };
            wm.debug(|| {
                format!(
                    "[watch] stored {stored} declaration signature(s) in {:?} ({state})\n",
                    start.elapsed()
                )
            });
        });
        *self.signature_job.lock().unwrap() = Some((cancel, job));
    }

    fn stop_signature_job(&self) {
        let job = self.signature_job.lock().unwrap().take();
        if let Some((cancel, job)) = job {
            cancel.call();
            job.recv().expect("the signature computation panicked");
        }
    }

    // orchestrator.go:515
    fn check_tasks_for_event_changes(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        state: &watchmanager::WatchState,
        changed_paths: &FxHashMap<String, tsrs_fswatch::EventKind>,
        needs_config_update: &mut bool,
        needs_update: &mut bool,
    ) {
        let normalized_paths: FxHashMap<Path, tsrs_fswatch::EventKind> =
            changed_paths.iter().map(|(p, &k)| (self.to_path(p), k)).collect();
        let order = self.order.lock().unwrap().clone();
        for config in &order {
            let path = self.to_path(config);
            let task = self.get_task(&path);
            task.built_program.store(false, std::sync::atomic::Ordering::SeqCst);
            task.defer_watch_changes();
            if self.task_config_changed(&task, &normalized_paths) {
                task.reset_config(self, &path);
                *needs_config_update = true;
                *needs_update = true;
                continue;
            }
            let Some(resolved) = task.resolved_opt() else {
                continue;
            };
            if self.task_inputs_changed(&task, &resolved, &normalized_paths) {
                task.reset_status();
                task.set_watch_changes(Some(
                    normalized_paths.iter().map(|(p, &k)| (p.clone(), k)).collect(),
                ));
                *needs_update = true;
            }
            task.built.reset();
            task.done.reset();

            // tsrs-only: the wildcard file set changes only when a file it may match appears or goes, or a directory
            // does; an edit of a file already in it cannot change it, so the reload (a walk of the project, 60 ms on
            // vscode, before the cycle is even reported) is skipped. Go reloads every cycle.
            if !self.file_names_may_change(&resolved, changed_paths) {
                continue;
            }
            let new_config = db.store_config(
                resolved.reload_file_names_of_parsed_command_line(CompilerHost::fs(self.host())),
            );
            if resolved.file_names() != new_config.file_names() {
                // tsrs-only (Go's GC): a region of its own, as in watcher.rs `reload_config_file_names`; the programs
                // of other projects may use the config too (`free_unreachable_watch_data`).
                let (new_config, region) = crate::watchmem::config_in_region(new_config);
                self.host().watch_config_regions.insert(path.clone(), new_config, region);
                self.host().resolved_references.store(path, Some(new_config));
                *task.resolved.lock().unwrap() = Some(new_config);
                // The program the task built last has the old file list: its next build, in this cycle or (when the
                // task is up to date, as when the new file is no newer than the outputs) a later one, is a full one.
                task.set_watch_changes(None);
                task.forget_unbuilt_watch_changes();
                task.reset_status();
                *needs_update = true;
            }
        }
        if *needs_update {
            return;
        }
        // A new or removed directory under a watched one can change wildcard matches.
        let fs = CompilerHost::fs(self.host());
        let mut keys: Vec<&String> = changed_paths.keys().collect();
        keys.sort();
        if keys.into_iter().any(|p| {
            fs.directory_exists(p)
                && WatchManager::is_path_under_watch(state, p, &self.compare_paths_options)
                && self.directory_change_matters(p)
        }) {
            // The directory can change what a module resolves to (a package moved into a node_modules): each task's
            // next build is a full one, whether it builds in this cycle or, up to date now, in a later one.
            for config in &order {
                let task = self.get_task(&self.to_path(config));
                task.forget_unbuilt_watch_changes();
                task.reset_status();
                task.built.reset();
                task.done.reset();
            }
            *needs_update = true;
        }
    }

    // tsrs-only (see `check_tasks_for_event_changes`).
    fn file_names_may_change(
        &self,
        resolved: &tsrs_tsoptions::ParsedCommandLine<'db>,
        changed_paths: &FxHashMap<String, tsrs_fswatch::EventKind>,
    ) -> bool {
        if resolved.config_file.is_none()
            || resolved
                .wildcard_directories()
                .is_none_or(tsrs_core::collections::OrderedMap::is_empty)
        {
            return false;
        }
        let fs = CompilerHost::fs(self.host());
        let names = resolved.file_names_by_path();
        let cwd = self.opts.sys.get_current_directory();
        let may_change = |p: &str| {
            let listed = names.get(&self.to_path(p));
            let is_name = listed.is_some();
            if fs.file_exists(p) {
                // An edit of a listed file keeps the set (unless it was renamed in case only: the path is the same,
                // the spelling is not); a new file changes it if the wildcards may match it.
                match listed {
                    Some(name) => tspath::get_normalized_absolute_path(name, cwd) != p,
                    None => resolved.possibly_matches_file_name(p),
                }
            } else {
                // A listed file went, or a directory came or went (a directory exists, or it is gone like a file).
                is_name
                    || fs.directory_exists(p)
                    || resolved.possibly_matches_directory_name(&self.to_path(p))
                    || resolved.possibly_matches_file_name(p)
            }
        };
        let aliases = self.wildcard_directory_aliases(resolved);
        changed_paths.keys().any(|p| {
            may_change(p) || paths_in_wildcard_directories(&aliases, p).any(|p| may_change(&p))
        })
    }

    // tsrs-only: the wildcard directories whose real path differs (reached through a symlink, a junction or a Windows
    // 8.3 name), as (real path, directory). Their events have the real path (`compute_desired_watches` watches that),
    // but the wildcards match only the project's own spelling.
    fn wildcard_directory_aliases(
        &self,
        resolved: &tsrs_tsoptions::ParsedCommandLine,
    ) -> Vec<(String, String)> {
        resolved
            .wildcard_directories()
            .into_iter()
            .flat_map(|dirs| dirs.keys())
            .map(|dir| (self.cached_realpath(dir), dir.clone()))
            .filter(|(real, dir)| real != dir)
            .collect()
    }

    // The tsconfig, an extended config, or a content mapper's package manifest changed.
    fn task_config_changed(
        &self,
        task: &BuildTask<'db>,
        changed: &FxHashMap<Path, tsrs_fswatch::EventKind>,
    ) -> bool {
        if changed.contains_key(&self.to_path(&task.config)) {
            return true;
        }
        let Some(resolved) = task.resolved_opt() else {
            return false;
        };
        resolved
            .extended_source_files()
            .iter()
            .any(|file| changed.contains_key(&self.to_path(file)))
            || resolved
                .content_mappers()
                .iter()
                .filter(|m| !m.package_directory.is_empty() && m.contribution_id.is_empty())
                .any(|m| {
                    changed.contains_key(
                        &self.to_path(&tspath::combine_paths(
                            &m.package_directory,
                            &["package.json"],
                        )),
                    )
                })
    }

    // A root file, content mapper input, buildinfo-recorded dependency, or package.json lookup changed.
    fn task_inputs_changed(
        &self,
        task: &BuildTask<'db>,
        resolved: &tsrs_tsoptions::ParsedCommandLine<'db>,
        changed: &FxHashMap<Path, tsrs_fswatch::EventKind>,
    ) -> bool {
        if let Some(project) = task.content_mapper_project_opt() {
            match project.watched_files() {
                Err(err) => {
                    task.set_content_mapper_project_err(err);
                    return true;
                }
                Ok(watched_files) => {
                    if watched_files.iter().any(|f| changed.contains_key(&self.to_path(f))) {
                        task.refresh_content_mapper_project(self);
                        return true;
                    }
                }
            }
        }
        let mut roots: Set<Path> = Set::default();
        for file in resolved.file_names() {
            let fp = self.to_path(file);
            if changed.contains_key(&fp) {
                return true;
            }
            roots.add(fp);
        }
        if let Some((bi_path, build_info)) = task.build_info_snapshot() {
            let build_info_dir = tspath::get_directory_path(bi_path.as_str());
            let dependency_changed = build_info.file_names.iter().any(|file_name| {
                let fp =
                    self.to_path(&self.resolve_build_info_file_name(file_name, &build_info_dir));
                !roots.has(&fp) && changed.contains_key(&fp)
            });
            if dependency_changed
                || build_info
                    .get_package_jsons(&build_info_dir)
                    .iter()
                    .any(|p| self.package_json_lookup_changed(p, changed))
                || build_info
                    .get_missing_package_jsons(&build_info_dir)
                    .iter()
                    .any(|p| self.package_json_lookup_changed(p, changed))
            {
                return true;
            }
        }
        task.package_jsons().iter().any(|p| self.package_json_lookup_changed(p, changed))
    }

    // orchestrator.go:673
    fn package_json_lookup_changed(
        &self,
        package_json: &str,
        changed_paths: &FxHashMap<Path, tsrs_fswatch::EventKind>,
    ) -> bool {
        let package_json_path = self.to_path(package_json);
        if changed_paths.contains_key(&package_json_path) {
            return true;
        }
        changed_paths.iter().any(|(changed, &kind)| {
            kind == tsrs_fswatch::EventKind::DELETE
                && tspath::contains_path(
                    changed.as_str(),
                    package_json_path.as_str(),
                    &self.compare_paths_options,
                )
        })
    }

    // orchestrator.go:686
    fn compute_desired_watches(&self) -> FxHashMap<String, bool> {
        let mut desired_dirs = DirWatchSet::new(&self.compare_paths_options);
        let fs = CompilerHost::fs(self.host());
        let mut symlink_checked: FxHashSet<String> = FxHashSet::default();
        let order = self.order.lock().unwrap().clone();
        for config in order {
            let task = self.get_task(&self.to_path(&config));
            desired_dirs.set(&fs.realpath(&tspath::get_directory_path(&task.config)), false);
            let Some(resolved) = task.resolved_opt() else {
                continue;
            };
            for cfg_path in resolved.extended_source_files() {
                desired_dirs
                    .set(&tspath::get_directory_path(&fs.realpath(cfg_path.as_str())), false);
            }
            if let Some(wildcards) = resolved.wildcard_directories() {
                for (dir, &recursive) in wildcards {
                    desired_dirs.set(&fs.realpath(dir), recursive);
                }
            }
            for file_name in resolved.file_names() {
                let abs_path = tspath::get_normalized_absolute_path(
                    file_name,
                    self.opts.sys.get_current_directory(),
                );
                add_program_file_watch_dir(
                    &mut desired_dirs,
                    &tspath::get_directory_path(&abs_path),
                    fs,
                    &mut symlink_checked,
                );
                for mapper in resolved.content_mappers() {
                    if mapper.package_directory.is_empty() || !mapper.contribution_id.is_empty() {
                        continue;
                    }
                    let manifest_path =
                        tspath::combine_paths(&mapper.package_directory, &["package.json"]);
                    add_watch_dir(&mut desired_dirs, &tspath::get_directory_path(&manifest_path));
                }
            }
            if let Some(project) = task.content_mapper_project_opt() {
                match project.watched_files() {
                    Err(err) => task.set_content_mapper_project_err(err),
                    Ok(watched_files) => {
                        for file_name in watched_files {
                            add_watch_dir(
                                &mut desired_dirs,
                                &tspath::get_directory_path(&fs.realpath(&file_name)),
                            );
                        }
                    }
                }
            }
            // Non-root dependency directories from the buildinfo (e.g. node_modules .d.ts files).
            if let Some((bi_path, build_info)) = task.build_info_snapshot() {
                let build_info_dir = tspath::get_directory_path(bi_path.as_str());
                let roots: Set<Path> = tsrs_core::collections::new_set_from_items(
                    resolved.file_names().iter().map(|f| self.to_path(f)),
                );
                for file_name in &build_info.file_names {
                    let abs_path = self.cached_realpath(
                        &self.resolve_build_info_file_name(file_name, &build_info_dir),
                    );
                    if roots.has(&self.to_path(&abs_path)) {
                        continue;
                    }
                    add_program_file_watch_dir(
                        &mut desired_dirs,
                        &tspath::get_directory_path(&abs_path),
                        fs,
                        &mut symlink_checked,
                    );
                }
                for package_json in build_info.get_package_jsons(&build_info_dir) {
                    add_package_json_watch_dirs(&mut desired_dirs, &package_json);
                }
                for package_json in build_info.get_missing_package_jsons(&build_info_dir) {
                    add_package_json_watch_dirs(&mut desired_dirs, &package_json);
                }
            }
            for package_json in task.package_jsons() {
                add_package_json_watch_dirs(&mut desired_dirs, &package_json);
            }
        }
        let dirs = desired_dirs.dirs();
        // tsrs-only (`directory_change_matters`): the wanted directories and their ancestors, before a missing one is
        // replaced by its nearest existing ancestor.
        let mut wanted: FxHashSet<Path> = FxHashSet::default();
        #[expect(clippy::iter_over_hash_type, reason = "builds a set; the order does not matter")]
        for dir in dirs.keys() {
            let mut p = self.to_path(dir);
            while wanted.insert(p.clone()) {
                let parent = p.get_directory_path();
                if parent == p {
                    break;
                }
                p = parent;
            }
        }
        *self.wanted_watch_dirs.lock().unwrap() = wanted;
        self.wm.resolve_desired_dirs(&dirs)
    }

    // tsrs-only: computing the watches took one realpath per file the build info lists, every cycle (10k files, 290 ms
    // of a 400 ms vscode cycle). A real path changes only when a symlink on it does, and such a change is an event
    // for a symlink, a directory or a removed path, which clears the cache (`invalidate_realpaths`).
    fn cached_realpath(&self, path: &str) -> String {
        if let Some(real) = self.realpaths.lock().unwrap().get(path) {
            return real.clone();
        }
        let real = CompilerHost::fs(self.host()).realpath(path);
        self.realpaths.lock().unwrap().insert(path.to_string(), real.clone());
        real
    }

    fn invalidate_realpaths(
        &self,
        changed_paths: &FxHashMap<String, tsrs_fswatch::EventKind>,
        overflow: bool,
    ) {
        let fs = CompilerHost::fs(self.host());
        let structural = overflow
            || changed_paths.keys().any(|p| {
                std::fs::symlink_metadata(p).map_or(true, |m| m.file_type().is_symlink())
                    || fs.directory_exists(p)
            });
        if structural {
            self.realpaths.lock().unwrap().clear();
        }
    }

    // tsrs-only: a directory that appeared or changed under a watched one matters when a project's wildcards may
    // match it, when it is (an ancestor of) a directory the build wants watched, or when it is or lies in a
    // node_modules (an installed package: the build info does not list the module lookups that found nothing). Go counts any directory under any watch and rebuilds every project, so a directory made beside the
    // projects (whose parent is watched for a lookup) rebuilt them all.
    fn directory_change_matters(&self, dir: &str) -> bool {
        let p = self.to_path(dir);
        if watchmanager::is_in_node_modules(&p)
            || self.wanted_watch_dirs.lock().unwrap().contains(&p)
        {
            return true;
        }
        let order = self.order.lock().unwrap().clone();
        order.iter().any(|config| {
            self.get_task(&self.to_path(config)).resolved_opt().is_some_and(|resolved| {
                resolved.possibly_matches_directory_name(&p)
                    || paths_in_wildcard_directories(
                        &self.wildcard_directory_aliases(&resolved),
                        dir,
                    )
                    .any(|p| resolved.possibly_matches_directory_name(&self.to_path(&p)))
            })
        })
    }

    // orchestrator.go:906
    fn get_writer(&self, task: Option<&BuildTask<'db>>) -> Writer<'static> {
        let sys = self.opts.sys.clone();
        match task {
            None => std::sync::Arc::new(move |t: &str| sys.write(t)),
            Some(task) => {
                let builder = {
                    let result = task.result.lock().unwrap();
                    Arc::clone(&result.as_ref().unwrap().builder)
                };
                std::sync::Arc::new(move |t: &str| builder.lock().unwrap().push_str(t))
            }
        }
    }

    // orchestrator.go:913
    fn create_builder_status_reporter(
        &self,
        task: Option<&BuildTask<'db>>,
    ) -> DiagnosticReporter<'db, 'db> {
        create_builder_status_reporter(
            self.opts.sys.clone(),
            self.get_writer(task),
            &self.opts.command.compiler_options,
            self.opts.testing.clone(),
        )
    }

    // orchestrator.go:917
    fn create_diagnostic_reporter(
        &self,
        task: Option<&BuildTask<'db>>,
    ) -> DiagnosticReporter<'db, 'db> {
        // API diagnostics are rendered through a borrowed view once the workers have joined.
        if self.api_mode {
            return Box::new(|_| {});
        }
        create_diagnostic_reporter_with_writer(
            self.opts.sys.clone(),
            self.get_writer(task),
            Some(&self.opts.command.compiler_options),
        )
    }
}

// Go's `tsc.Watcher` for the test harness.
struct OrchestratorWatcher<'db>(Arc<Orchestrator<'db>>);

impl<'db> tsc::Watcher<'db> for OrchestratorWatcher<'db> {
    fn do_cycle(&mut self, ctx: &Context) {
        self.0.do_cycle(self.0.host.db, ctx);
    }
}

// tsrs-only: the event path `path` as the project spells it, for each of the `aliases`
// (`wildcard_directory_aliases`) that it lies in.
fn paths_in_wildcard_directories<'a>(
    aliases: &'a [(String, String)],
    path: &'a str,
) -> impl Iterator<Item = String> + 'a {
    aliases.iter().filter_map(move |(real, dir)| {
        let rest = path.strip_prefix(real.as_str())?;
        (rest.is_empty() || rest.starts_with('/')).then(|| format!("{dir}{rest}"))
    })
}

// orchestrator.go:774
fn add_watch_dir(desired_dirs: &mut DirWatchSet, dir: &str) {
    if !desired_dirs.covered(dir) && watchmanager::can_watch_directory(dir) {
        desired_dirs.set(dir, false);
    }
}

// orchestrator.go:780: a program file's directory is watched at any depth; add_watch_dir's guard keeps lookup
// locations from watching something as broad as / or /home.
//
// tsrs-only: a directory covered only by a recursive watch above it, but reached through a symlink, gets a watch of its
// own (`symlink_checked` holds the directories already checked); see watcher.rs `compute_desired_watches`.
fn add_program_file_watch_dir(
    desired_dirs: &mut DirWatchSet,
    dir: &str,
    fs: &dyn tsrs_vfs::FS,
    symlink_checked: &mut FxHashSet<String>,
) {
    if !desired_dirs.covered(dir)
        || (!desired_dirs.has(dir)
            && symlink_checked.insert(dir.to_string())
            && fs.realpath(dir) != dir)
    {
        desired_dirs.set(dir, false);
    }
}

// orchestrator.go:786: a package.json's directory, plus its ancestors up to the enclosing node_modules' parent.
fn add_package_json_watch_dirs(desired_dirs: &mut DirWatchSet, package_json: &str) {
    let dir = tspath::get_directory_path(package_json);
    let mut dirs = vec![dir.clone()];
    let mut current = dir.clone();
    loop {
        let parent = tspath::get_directory_path(&current);
        if parent.is_empty() || parent == current {
            add_watch_dir(desired_dirs, &dir);
            return;
        }
        dirs.push(parent.clone());
        if tspath::get_base_file_name(&parent) == "node_modules" {
            let grandparent = tspath::get_directory_path(&parent);
            if !grandparent.is_empty() && grandparent != parent {
                dirs.push(grandparent);
            }
            break;
        }
        current = parent;
    }
    for dir in &dirs {
        add_watch_dir(desired_dirs, dir);
    }
}

impl Drop for Orchestrator<'_> {
    fn drop(&mut self) {
        if self.api_mode && std::env::var_os("TSRS_REGION_LOG").is_some() {
            let tasks = self.tasks.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
            eprintln!("regions: api orchestrator freed ({} tasks)", tasks.len());
        }
    }
}

/// Keep tasks private to this handle. Programs and diagnostics borrow the
/// caller's graph, and each operation renders its result before returning.
pub struct ApiOrchestrator<'db>(Arc<Orchestrator<'db>>);

pub struct ApiBuildResult<R> {
    pub status: Option<ExitStatus>,
    pub diagnostics: Vec<R>,
    pub statistics: Statistics,
    pub files_to_delete: Vec<String>,
}

impl<'db> ApiOrchestrator<'db> {
    pub fn new(
        db: tsrs_compiler::ProgramDb<'db>,
        sys: Arc<dyn tsc::System + Send>,
        command: Arc<ParsedBuildCommandLine<'db>>,
    ) -> Self {
        let opts = Options { sys: SystemRef::Shared(sys), command, testing: None };
        Self(create_orchestrator(
            db,
            opts,
            false,
            true,
            crate::watchmem::Freer::inline(),
            None,
            None,
        ))
    }

    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "build and clean operations must not overlap on the same task graph"
    )]
    pub fn build<R>(
        &mut self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        project: &str,
        only_references: bool,
        render: impl FnMut(tsrs_compiler::diagnosticwriter::DiagnosticView<'db, '_>) -> R,
    ) -> ApiBuildResult<R> {
        Self::render(self.0.build_for_api(db, ctx, project, only_references), render)
    }

    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "build and clean operations must not overlap on the same task graph"
    )]
    pub fn clean<R>(
        &mut self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        project: &str,
        only_references: bool,
        render: impl FnMut(tsrs_compiler::diagnosticwriter::DiagnosticView<'db, '_>) -> R,
    ) -> ApiBuildResult<R> {
        Self::render(self.0.clean_for_api(db, ctx, project, only_references), render)
    }

    fn render<R>(
        result: OrchestratorResult<'db>,
        render: impl FnMut(tsrs_compiler::diagnosticwriter::DiagnosticView<'db, '_>) -> R,
    ) -> ApiBuildResult<R> {
        ApiBuildResult {
            status: result.status,
            diagnostics: result
                .errors
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(tsrs_compiler::diagnosticwriter::DiagnosticView::new)
                .map(render)
                .collect(),
            statistics: result.statistics,
            files_to_delete: result.files_to_delete.unwrap_or_default(),
        }
    }
}

// orchestrator.go:921
pub fn new_orchestrator<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    opts: Options<'db>,
) -> Arc<Orchestrator<'db>> {
    create_orchestrator(db, opts, false, false, crate::watchmem::Freer::inline(), None, None)
}

// A command-line build watch can finish every worker in the outgoing
// graph before opening the next one. A test watcher can publish borrowed
// programs between cycles and therefore stays in its caller's graph.
struct WatchGraph {
    budget: crate::watchmem::Budget,
    resumed: bool,
    replace: AtomicBool,
    previous: Mutex<FxHashMap<Path, WatchTask>>,
    saved_errors: AtomicUsize,
}

fn run_watch(ctx: &Context, options: &Options<'_>) -> ExitStatus {
    let mut wm = None;
    let libraries = tsrs_compiler::WatchLibraries::enabled();
    let mut previous = FxHashMap::default();
    loop {
        let status = crate::watchmem::with_graph(&libraries, |db, budget| {
            crate::watchmem::Freer::with_workers(false, true, |freer| {
                let session = WatchGraph {
                    budget,
                    resumed: wm.is_some(),
                    replace: AtomicBool::new(false),
                    previous: Mutex::new(std::mem::take(&mut previous)),
                    saved_errors: AtomicUsize::new(0),
                };
                let opts = Options {
                    sys: options.sys.clone(),
                    command: Arc::new(options.command.for_execution()),
                    testing: None,
                };
                let o =
                    create_orchestrator(db, opts, false, false, freer, Some(session), wm.take());
                let status = Arc::clone(&o).start(ctx).status;
                let session = o.watch_graph.as_ref().unwrap();
                // Relaxed: this flag is set and read by the watch driver.
                if session.replace.load(Ordering::Relaxed) && !ctx.is_canceled() {
                    wm = Some(Arc::clone(&o.wm));
                    for config in o.order() {
                        let path = o.to_path(&config);
                        let task = o.get_task(&path);
                        previous.insert(path, task.finish_watch_cycle(&o));
                    }
                } else {
                    o.wm.close_all_watches();
                }
                status
            })
        });
        if wm.is_none() {
            return status;
        }
    }
}

pub(crate) fn run_cli<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    ctx: &Context,
    opts: Options<'db>,
) -> CommandLineResult<'db> {
    if opts.command.compiler_options.watch.is_true() && opts.testing.is_none() {
        return CommandLineResult { status: run_watch(ctx, &opts), watcher: None };
    }
    let one_shot = !opts.command.compiler_options.watch.is_true() && opts.testing.is_none();
    crate::watchmem::Freer::with_workers(opts.testing.is_some(), !one_shot, |freer| {
        create_orchestrator(db, opts, one_shot, false, freer, None, None).start(ctx)
    })
}

fn create_orchestrator<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    opts: Options<'db>,
    one_shot_cli: bool,
    api_mode: bool,
    freer: crate::watchmem::Freer<'db>,
    watch_graph: Option<WatchGraph>,
    previous_watches: Option<Arc<WatchManager>>,
) -> Arc<Orchestrator<'db>> {
    // Several projects build at once: no pool sizes itself for the whole machine (the build task sizes each project's).
    tsrs_compiler::use_go_default_checker_count();
    let sys = &*opts.sys;
    let compare_paths_options = ComparePathsOptions {
        current_directory: sys.get_current_directory().to_string(),
        use_case_sensitive_file_names: sys.fs().use_case_sensitive_file_names(),
    };
    let summary_options = tsc::error_summary_options(sys, &opts.command.compiler_options);
    let watch = opts.command.compiler_options.watch.is_true();
    let watch_status_reporter = watch.then(|| {
        tsc::create_watch_status_reporter(
            opts.sys.clone(),
            &opts.command.compiler_options,
            opts.testing.clone(),
        )
    });

    let fs = sys.fs();
    let writer = opts.sys.clone();
    let wm = previous_watches.unwrap_or_else(|| {
        WatchManager::new(
            Arc::new(move |t: &str| writer.write(t)),
            Box::new(move |d: &str| fs.directory_exists(d)),
        )
    });
    if watch
        && let Some(backend) =
            opts.testing.as_deref().and_then(tsc::CommandLineTesting::watch_backend)
    {
        WatchManager::set_backend(&mut wm.lock(), backend);
    }
    let cached_fs = Arc::new(tsrs_vfs::cachedvfs::from(sys.fs()));
    let compiler_host: Arc<dyn CompilerHost<'db> + 'db> = tsrs_compiler::new_compiler_host(
        db,
        sys.get_current_directory(),
        Arc::<tsrs_vfs::cachedvfs::FS<_>>::clone(&cached_fs),
        sys.default_library_path(),
        None,
        None,
        None,
    );
    Arc::new_cyclic(|orchestrator| Orchestrator {
        host: Arc::new(HostImpl {
            db,
            orchestrator: Weak::clone(orchestrator),
            compare_paths_options: compare_paths_options.clone(),
            host: compiler_host,
            cached_fs,
            extended_config_cache: Mutex::new(Arc::new(tsc::ExtendedConfigCache::new(db))),
            source_files: ParseCache::default(),
            config_times: Mutex::new(FxHashMap::default()),
            resolved_references: ParseCache::default(),
            m_times: std::sync::RwLock::new(Arc::default()),
            watch_source_files: watch.then(|| Mutex::new(FxHashMap::default())),
            watch_writes: Mutex::new(FxHashMap::default()),
        }),
        opts,
        compare_paths_options,
        tasks: Mutex::new(FxHashMap::default()),
        order: Mutex::new(Vec::new()),
        errors: Mutex::new(Vec::new()),
        graph_generated: AtomicBool::new(false),
        aborted: AtomicBool::new(false),
        summary_options,
        watch_status_reporter,
        wm,
        watch_graph,
        freer,
        signature_job: Mutex::new(None),
        schedule_order: Mutex::new(Vec::new()),
        wanted_watch_dirs: Mutex::new(FxHashSet::default()),
        realpaths: Mutex::new(FxHashMap::default()),
        checker_budget: OnceLock::new(),
        api_mode,
        one_shot_cli,
        api_clean_exists: Mutex::new(FxHashMap::default()),
        content_mapper_host: Mutex::new(None),
    })
}
