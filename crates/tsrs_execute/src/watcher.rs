// Port of Go `execute/watcher.go`: `tsc --watch` for one project. Each cycle drains the file system events, decides
// whether they matter to the program (the paths the last build read, wildcard matches, watched directories), and
// rebuilds: in place when exactly one already-parsed file changed (`Program::reuse_program`), otherwise with a full
// `new_program` over a source file cache keyed by modification time. Either way the incremental program carries the
// old one's diagnostics and signatures, so only affected files are checked again.

use std::sync::Arc;
use std::time::SystemTime;

use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use tsrs_ast::{SourceFile, SourceFileParseOptions, new_compiler_diagnostic};
use tsrs_compiler::{
    CompilerHost, Context, Program, ProgramOptions, WriteFileData, new_compiler_host, new_program,
};
use tsrs_contentmapper as contentmapper;
use tsrs_core::collections::SyncMap;
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{CompilerOptions, P};
use tsrs_diagnostics as diagnostics;
use tsrs_fswatch::EventKind;
use tsrs_tsoptions::{self as tsoptions, CompilerOptionsValue, Mapper, ParsedCommandLine};
use tsrs_vfs::{FS, cachedvfs, trackingvfs};

use crate::tsc::{
    self, CommandLineTesting, DiagnosticReporter, DiagnosticsReporter, EmitInput,
    ExtendedConfigCache, SystemRef,
};
use crate::watchmanager::{self, DirWatchSet, WatchManager, WatchState};
use crate::watchmem::Freer;

#[derive(Clone, Copy)]
struct CachedSourceFile<'db> {
    file: P<'db, SourceFile<'db>>,
    mod_time: Option<SystemTime>,
}

type SourceFileCache<'db> = Arc<SyncMap<Path, CachedSourceFile<'db>>>;

/// Go `watchCompilerHost`: the compiler host, with parsed files reused while their modification time is unchanged.
struct WatchCompilerHost<'db> {
    db: tsrs_compiler::ProgramDb<'db>,
    inner: Arc<dyn CompilerHost<'db> + 'db>,
    cache: SourceFileCache<'db>,
}

impl<'db> CompilerHost<'db> for WatchCompilerHost<'db> {
    fn fs(&self) -> &dyn FS {
        self.inner.fs()
    }
    fn default_library_path(&self) -> &str {
        self.inner.default_library_path()
    }
    fn get_current_directory(&self) -> &str {
        self.inner.get_current_directory()
    }
    fn trace(&self, msg: &'static tsrs_diagnostics::Message, args: &[&dyn std::fmt::Display]) {
        self.inner.trace(msg, args);
    }
    fn get_source_file(&self, opts: SourceFileParseOptions) -> Option<P<'db, SourceFile<'db>>> {
        let info = self.inner.fs().stat(&opts.file_name);
        if let Some(cached) = self.cache.load(&opts.path)
            && let Some(info) = &info
            && info.mod_time() == cached.mod_time
        {
            return Some(cached.file);
        }
        let path = opts.path.clone();
        let file = self.db.watch_libraries.get_source_file(self.db, &*self.inner, opts);
        match file {
            Some(file) => {
                if let Some(info) = info {
                    self.cache.store(path, CachedSourceFile { file, mod_time: info.mod_time() });
                }
            }
            None => self.cache.delete(&path),
        }
        file
    }
    fn get_content_mapped_source_files(
        &self,
        parse_options: SourceFileParseOptions,
        mapper: &Mapper,
    ) -> Result<contentmapper::SourceFiles<'db>, contentmapper::Error> {
        self.inner.get_content_mapped_source_files(parse_options, mapper)
    }
    fn content_mapper_project(&self) -> Option<Arc<dyn contentmapper::Project>> {
        self.inner.content_mapper_project()
    }
    fn get_resolved_project_reference(
        &self,
        file_name: &str,
        path: Path,
    ) -> Option<P<'db, ParsedCommandLine<'db>>> {
        self.inner.get_resolved_project_reference(file_name, path)
    }
}

// Files per declaration emit of `start_signature_job`: what a new cycle may wait for once it cancels the job.
pub(crate) const SIGNATURE_JOB_CHUNK: usize = 256;

pub struct Watcher<'db> {
    db: tsrs_compiler::ProgramDb<'db>,
    sys: SystemRef<'static>,
    // Frees what the last `install_program` replaced, once the cycle has reported (`free_replaced_program`).
    free_replaced: Option<Box<dyn FnOnce() + Send + 'db>>,
    // The background computation of the program's placeholder signatures (`start_signature_job`).
    signature_job: Option<(tsrs_core::context::CancelFunc, std::sync::mpsc::Receiver<()>)>,
    config_file_name: String,
    config: P<'db, ParsedCommandLine<'db>>,
    compiler_options_from_command_line: P<'db, CompilerOptions>,
    command_line_raw: Option<CompilerOptionsValue>,
    report_diagnostic: DiagnosticReporter<'db, 'db>,
    report_error_summary: DiagnosticsReporter<'db, 'db>,
    report_watch_status: tsc::WatchStatusReporter<'db>,
    testing: Option<Arc<dyn CommandLineTesting>>,

    // Created once per watch session (when enabled) and reused across cycles.
    content_mapper_host: Option<Arc<dyn contentmapper::Host>>,
    content_mapper_project: Option<Arc<dyn contentmapper::Project>>,

    program: Option<Arc<tsrs_incremental::Program<'db>>>,
    extended_config_cache: Arc<ExtendedConfigCache<'db>>,
    config_modified: bool,
    config_has_errors: bool,
    config_file_paths: Vec<String>,

    source_file_cache: SourceFileCache<'db>,
    freer: Freer<'db>,

    wm: Arc<WatchManager>,
    seen_files: FxHashSet<Path>, // all build dependencies (for event filtering)
    seen_directories: FxHashSet<Path>,
    emitted_files: SyncMap<Path, Path>, // output → source; empty source for build info
    config_mtimes: FxHashMap<String, Option<SystemTime>>,
    watch_set_dirty: bool,
    // A reason that requires a full `new_program` rebuild (an overflow, a mid-cycle watch failure, a newly appeared
    // project file, a changed non-source dependency). Unlike `watch_set_dirty` it is kept until a full rebuild runs, so
    // the single-file fast path cannot reuse a stale program.
    force_full_rebuild: bool,
    program_ready: bool,

    // Test-only observability of which build path was taken.
    fast_path_builds: usize,
    full_builds: usize,
}

impl<'db> tsc::Watcher<'db> for Watcher<'db> {
    fn as_single_project(&self) -> Option<&Watcher<'db>> {
        Some(self)
    }
    fn do_cycle(&mut self, ctx: &Context) {
        Watcher::do_cycle(self, self.db, ctx);
    }
}

/// Only owned state crosses into the next graph. The native backend
/// keeps recording edits while the old graph and its workers go away.
struct History {
    invalid_config: bool,
    wm: Arc<WatchManager>,
    file_name: String,
    emitted_files: SyncMap<Path, Path>,
    snapshot: tsrs_incremental::WatchSnapshot,
    command_line_raw: Option<CompilerOptionsValue>,
    report_options: CompilerOptions,
    content_mapper_host: Option<Arc<dyn contentmapper::Host>>,
}

pub(crate) struct Session {
    budget: crate::watchmem::Budget,
    history: Option<History>,
}

/// The command line has already been parsed, including any response files.
/// Only its compiler options need a new handle at the start of a graph.
pub(crate) fn run_session(
    ctx: &Context,
    sys: &SystemRef<'static>,
    command: &ParsedCommandLine<'_>,
    start: impl for<'db> FnOnce(
        tsrs_compiler::ProgramDb<'db>,
        P<'db, ParsedCommandLine<'db>>,
        &mut Session,
    ) -> tsc::ExitStatus,
) -> tsc::ExitStatus {
    let libraries = tsrs_compiler::WatchLibraries::enabled();
    let mut start = Some(start);
    let mut history = None;
    loop {
        let status = crate::watchmem::with_graph(&libraries, |db, budget| {
            let options = P::new_owned(db, (*command.compiler_options().unwrap()).clone());
            let mut input = tsoptions::new_parsed_command_line(
                options,
                command.file_names().to_vec(),
                command.parsed_config.project_references.clone(),
                command.compare_paths_options.clone(),
            );
            input.raw = command.raw.clone();
            input
                .root_file_names_for_diagnostics
                .clone_from(&command.root_file_names_for_diagnostics);
            let command = db.store_config(input);
            let mut session = Session { budget, history: history.take() };
            let status = if let Some(start) = start.take() {
                start(db, command, &mut session)
            } else {
                let saved = session.history.as_ref().unwrap();
                run_watcher(
                    db,
                    ctx,
                    sys.clone(),
                    command,
                    options,
                    saved.command_line_raw.clone(),
                    tsc::create_diagnostic_reporter(sys, Some(&options)),
                    tsc::create_report_error_summary(sys.clone(), &saved.report_options),
                    None,
                    None,
                    Some(&mut session),
                );
                if ctx.is_canceled() {
                    tsc::ExitStatus::Cancelled
                } else {
                    tsc::ExitStatus::Success
                }
            };
            history = session.history;
            status
        });
        if history.is_none() {
            return status;
        }
    }
}

/// Go `createWatcher` + `start`. Without the test harness this blocks, running cycles until ctx is cancelled.
pub(crate) fn run_watcher<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    ctx: &Context,
    sys: SystemRef<'static>,
    config: P<'db, ParsedCommandLine<'db>>,
    compiler_options_from_command_line: P<'db, CompilerOptions>,
    command_line_raw: Option<CompilerOptionsValue>,
    report_diagnostic: DiagnosticReporter<'db, 'db>,
    report_error_summary: DiagnosticsReporter<'db, 'db>,
    testing: Option<Arc<dyn CommandLineTesting>>,
    backend: Option<Arc<dyn watchmanager::WatchBackend>>,
    session: Option<&mut Session>,
) -> Option<Box<Watcher<'db>>> {
    tsrs_core::memsplit::set_watch_session();
    let mut session = session;
    let saved = session.as_mut().and_then(|s| s.history.take());
    let wm = if let Some(h) = &saved {
        Arc::clone(&h.wm)
    } else {
        let writer = sys.writer();
        let fs = sys.fs();
        let wm =
            WatchManager::new(Arc::clone(&writer), Box::new(move |d: &str| fs.directory_exists(d)));
        if testing.is_none()
            && sys.get_environment_variable("TS_WATCH_DEBUG").is_some_and(|v| !v.is_empty())
        {
            wm.set_debug_log(Arc::clone(&writer));
        }
        if let Some(backend) = backend {
            WatchManager::set_backend(&mut wm.lock(), backend);
        }
        wm
    };
    let options = config.compiler_options().unwrap();
    let report_options =
        saved.as_ref().map_or_else(|| (*options).clone(), |h| h.report_options.clone());
    Freer::with_workers(testing.is_some(), true, |freer| {
        let mut w = Box::new(Watcher {
            db,
            sys: sys.clone(),
            free_replaced: None,
            signature_job: None,
            config_file_name: config
                .config_file
                .map_or_default(|f| f.source_file.file_name().to_string()),
            config,
            compiler_options_from_command_line,
            command_line_raw,
            report_diagnostic,
            report_error_summary,
            report_watch_status: tsc::create_watch_status_reporter(
                sys,
                &report_options,
                testing.clone(),
            ),
            testing,
            content_mapper_host: None,
            content_mapper_project: None,
            program: None,
            extended_config_cache: Arc::new(ExtendedConfigCache::new(db)),
            config_modified: false,
            config_has_errors: false,
            config_file_paths: Vec::new(),
            source_file_cache: Arc::default(),
            freer,
            wm,
            seen_files: FxHashSet::default(),
            seen_directories: FxHashSet::default(),
            emitted_files: SyncMap::default(),
            config_mtimes: FxHashMap::default(),
            watch_set_dirty: false,
            force_full_rebuild: false,
            program_ready: false,
            fast_path_builds: 0,
            full_builds: 0,
        });
        if let Some(mut previous) = saved {
            // An unrecoverable config error has already been reported.
            // Wait for a change before retrying. Keep a failed attempt
            // in its own graph too, even for a long run of broken saves.
            if previous.invalid_config {
                w.wm.run_until(ctx, |_| {
                    let _ = w.wm.drain_events();
                    true
                });
            }
            w.config_file_name.clone_from(&previous.file_name);
            if !ctx.is_canceled() && !w.config_file_name.is_empty() {
                let Some(config) = w.parse_config_file(db) else {
                    previous.invalid_config = true;
                    session.unwrap().history = Some(previous);
                    return None;
                };
                w.config = config;
            }
            if ctx.is_canceled() {
                w.content_mapper_host = previous.content_mapper_host;
            } else {
                w.resume(ctx, previous);
            }
        } else {
            w.start(db, ctx);
        }
        if w.testing.is_some() {
            return Some(w);
        }
        let wm = Arc::clone(&w.wm);
        w.freer.after_cycle();
        if let Some(session) = session.as_mut() {
            session.budget.start();
        }
        let mut replace = false;
        wm.run_until(ctx, |ctx| {
            let full = session.as_ref().is_some_and(|s| s.budget.full());
            replace = w.cycle(db, ctx, full);
            if !replace {
                w.freer.after_cycle();
            }
            replace
        });
        if replace && !ctx.is_canceled() {
            session.as_ref().unwrap().budget.report_replacement(&wm);
            let saved = History {
                invalid_config: w.config_has_errors,
                wm,
                file_name: w.config_file_name,
                emitted_files: w.emitted_files,
                snapshot: w.program.as_ref().unwrap().watch_snapshot(),
                command_line_raw: w.command_line_raw,
                report_options,
                content_mapper_host: w.content_mapper_host,
            };
            if let Some(project) = w.content_mapper_project.take() {
                let _ = project.close();
            }
            session.unwrap().history = Some(saved);
            return None;
        }
        // Cancellation can race the return from run_until during a switch.
        wm.close_all_watches();
        w.stop_signature_job();
        drop(tsc::ContentMapperCloser {
            host: w.content_mapper_host.take(),
            project: w.content_mapper_project.take(),
        });
        None
    })
}

impl<'db> Watcher<'db> {
    /// The previous graph already consumed a relevant event. Install a
    /// fresh program for that cycle with the same watches and output map.
    fn resume(&mut self, ctx: &Context, saved: History) {
        self.emitted_files = saved.emitted_files;
        self.content_mapper_host = saved.content_mapper_host;
        let wm = Arc::clone(&self.wm);
        let db = self.db;
        self.record_config_paths();
        if saved.invalid_config {
            self.report_watch_status
                .report(&diagnostics::FILE_CHANGE_DETECTED_STARTING_INCREMENTAL_COMPILATION, &[]);
        }
        self.replace_content_mapper_project(self.config);
        self.program = Some(saved.snapshot.restore(db));
        self.force_full_rebuild = true;
        self.watch_set_dirty = true;
        if self.do_build(db, ctx, &mut wm.lock(), false).is_err() {
            wm.force_overflow();
        }
    }

    fn start(&mut self, db: tsrs_compiler::ProgramDb<'db>, ctx: &Context) {
        self.content_mapper_host = tsc::new_content_mapper_host(
            ctx,
            self.sys.clone(),
            &self.config.compiler_options().unwrap(),
        );
        self.replace_content_mapper_project(self.config);
        let wm = Arc::clone(&self.wm);
        let mut state = wm.lock();
        let host = self.new_compiler_host(db, self.sys.fs());
        self.program = tsrs_incremental::read_build_info_program(
            db,
            self.config,
            &*tsrs_incremental::new_build_info_reader(Arc::clone(&host)),
            &*host,
        );

        self.record_config_paths();
        if self.testing.is_none() {
            wm.ensure_default_backend(&mut state);
        }
        self.report_watch_status.report(&diagnostics::STARTING_COMPILATION_IN_WATCH_MODE, &[]);
        self.watch_set_dirty = true;
        if self.do_build(db, ctx, &mut state, true).is_err() {
            wm.force_overflow();
        }
    }

    // tsrs-only: the watches start after the first build, so a file saved while that build ran (after it was read)
    // has no event; Go misses the edit until the next save (tsgo too). A file whose modification time is no longer
    // the one it was parsed at is queued as a change, and the first cycle picks it up. One stat per source file
    // (about 15 ms for 9k files), once, before the first build's status line (`do_build`): a file saved as soon as
    // "Watching for file changes." is printed would otherwise be queued here too, and its event, which arrives ~12 ms
    // later on macOS, would run a second cycle (as `-b --watch`, orchestrator.rs `watch`).
    fn queue_files_changed_during_build(&self, ctx: &Context) {
        if self.testing.is_some() || ctx.is_canceled() {
            return;
        }
        let fs = self.sys.fs();
        let mut changed: Vec<String> = Vec::new();
        for path in self.source_file_cache.keys() {
            let Some(cached) = self.source_file_cache.load(&path) else {
                continue;
            };
            let file_name = cached.file.file_name();
            if fs.stat(file_name).map(|s| s.mod_time()) != Some(cached.mod_time) {
                changed.push(file_name.to_string());
            }
        }
        if !changed.is_empty() {
            changed.sort();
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

    fn new_compiler_host(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        fs: Arc<dyn FS>,
    ) -> Arc<dyn CompilerHost<'db> + 'db> {
        new_compiler_host(
            db,
            self.sys.get_current_directory(),
            fs,
            self.sys.default_library_path(),
            Some(Arc::clone(&self.extended_config_cache)
                as Arc<dyn tsoptions::ExtendedConfigCache<'db> + Send + 'db>),
            Some(crate::execute::get_trace_from_sys(&self.sys, self.testing.clone())),
            self.content_mapper_project.clone(),
        )
    }

    fn replace_content_mapper_project(&mut self, config: P<'db, ParsedCommandLine<'db>>) {
        if self.content_mapper_host.is_none() {
            return;
        }
        let project = crate::execute::get_content_mapper_project(
            self.db,
            self.content_mapper_host.as_ref(),
            config,
        );
        if let Some(old) = self.content_mapper_project.take() {
            let _ = old.close();
        }
        self.content_mapper_project = project;
    }

    fn content_mapper_watched_files(&self, db: tsrs_compiler::ProgramDb<'db>) -> Vec<String> {
        let mut files: Vec<String> = self
            .config
            .content_mappers()
            .iter()
            .filter(|m| !m.package_directory.is_empty() && m.contribution_id.is_empty())
            .map(|m| tspath::combine_paths(&m.package_directory, &["package.json"]))
            .collect();
        if let Some(project) = &self.content_mapper_project {
            match project.watched_files() {
                Ok(dynamic) => files.extend(dynamic),
                Err(err) => {
                    (self.report_diagnostic)(tsrs_compiler::content_mapper_project_diagnostic(
                        db, &err,
                    ));
                    return files;
                }
            }
        }
        files.sort();
        files.dedup();
        files
    }

    fn compare_paths_options(&self) -> ComparePathsOptions {
        ComparePathsOptions {
            use_case_sensitive_file_names: self.sys.fs().use_case_sensitive_file_names(),
            current_directory: self.sys.get_current_directory().to_string(),
        }
    }

    fn to_path(&self, file_name: &str) -> Path {
        tspath::to_path(
            file_name,
            self.sys.get_current_directory(),
            self.sys.fs().use_case_sensitive_file_names(),
        )
    }

    fn compiler_program(&self) -> &Program<'db> {
        self.program.as_ref().expect("built").get_program()
    }

    fn compute_desired_watches(&self, seen_file_paths: &[String]) -> FxHashMap<String, bool> {
        let fs = self.sys.fs();
        let mut desired_dirs: FxHashMap<String, bool> = FxHashMap::default(); // dir → recursive

        // Wildcard directories from tsconfig (recursive or non-recursive)
        if self.config.config_file.is_some()
            && let Some(wildcards) = self.config.wildcard_directories()
        {
            for (dir, &recursive) in wildcards {
                desired_dirs.insert(fs.realpath(dir), recursive);
            }
        }
        // For no-config CLI mode, ensure CWD is watched
        if self.config.config_file.is_none() && desired_dirs.is_empty() {
            desired_dirs.insert(fs.realpath(self.sys.get_current_directory()), false);
        }
        // Config file parent directories as non-recursive watches
        for cfg_path in &self.config_file_paths {
            let dir = tspath::get_directory_path(&fs.realpath(cfg_path));
            desired_dirs.entry(dir).or_insert(false);
        }
        // For no-config CLI mode, also watch the CLI-specified files' directories
        if self.config.config_file.is_none() {
            for file_name in self.config.file_names() {
                let abs = tspath::get_normalized_absolute_path(
                    file_name,
                    self.sys.get_current_directory(),
                );
                desired_dirs.entry(tspath::get_directory_path(&fs.realpath(&abs))).or_insert(false);
            }
        }

        // Add parent directories for seen files not covered by existing dir watches. Resolve ancestor fallbacks first
        // so coverage checks use final dirs.
        let resolved_dirs = self.wm.resolve_desired_dirs(&desired_dirs);
        let mut coverage = DirWatchSet::new(&self.compare_paths_options());
        let mut resolved_sorted: Vec<(&String, &bool)> = resolved_dirs.iter().collect();
        resolved_sorted.sort();
        for (dir, &recursive) in resolved_sorted {
            coverage.set(dir, recursive);
        }
        let program_files = self.compiler_program().files_by_path();
        let root_files: FxHashSet<Path> =
            self.config.file_names().iter().map(|f| self.to_path(f)).collect();
        // tsrs-only: directories under a recursive watch that are reached through a symlink, checked once each.
        let mut symlink_checked: FxHashSet<String> = FxHashSet::default();
        for file_path in seen_file_paths {
            let dir = tspath::get_directory_path(file_path);
            if coverage.covered(&dir) {
                // tsrs-only: a recursive watch does not follow a symlinked directory below its root (FSEvents and
                // inotify both report the target's own path, which no watch covers), so a file read through one
                // would never be seen to change. Its directory gets a watch of its own, under the name the program
                // uses; the backend watches the target and reports the events under that name. Go misses these edits
                // (tsgo too).
                if !coverage.has(&dir)
                    && symlink_checked.insert(dir.clone())
                    && fs.realpath(&dir) != dir
                {
                    coverage.set(&dir, false);
                }
                continue;
            }
            // Seen files mix program files with lookup locations. Only lookups keep the depth check, so an imported
            // file outside the tsconfig directory (say /shared next to /app) is still watched. A root file is not in
            // the program while it is missing, but its directory stays watched so that recreating it rebuilds.
            let p = self.to_path(file_path);
            if program_files.contains_key(&p)
                || root_files.contains(&p)
                || watchmanager::can_watch_directory(&dir)
            {
                coverage.set(&dir, false);
            }
        }
        // Re-resolve in case newly added dirs don't exist
        self.wm.resolve_desired_dirs(&coverage.dirs())
    }

    fn reconcile_watches(
        &self,
        state: &mut WatchState,
        seen_file_paths: &[String],
    ) -> Result<(), tsrs_fswatch::Error> {
        let desired_dirs = self.compute_desired_watches(seen_file_paths);
        self.wm.reconcile_watches(state, &desired_dirs)
    }

    /// Go `DoCycle`.
    fn do_cycle(&mut self, db: tsrs_compiler::ProgramDb<'db>, ctx: &Context) {
        self.cycle(db, ctx, false);
    }

    fn cycle(&mut self, db: tsrs_compiler::ProgramDb<'db>, ctx: &Context, replace: bool) -> bool {
        let wm = Arc::clone(&self.wm);
        let mut state = wm.lock();
        if ctx.is_canceled() {
            return false;
        }

        let (mut changed_paths, overflow) = wm.drain_events();
        let has_events = !changed_paths.is_empty() || overflow;

        let manifest_changed = self.content_mapper_manifest_changed(&changed_paths);
        if self.recheck_ts_config(db, manifest_changed) {
            if replace && self.program_ready {
                self.stop_signature_job();
                return true;
            }
            return false;
        }

        if has_events && !overflow && !self.config_modified {
            // Filter fswatch events against known dependencies
            let event_count = changed_paths.len();
            self.filter_relevant_changes(db, &state, &mut changed_paths);
            if changed_paths.is_empty() {
                if let Some(log) = wm.debug_log() {
                    log(&format!(
                        "[watch] DoCycle: {event_count} event(s) not relevant to compilation, skipping rebuild\n"
                    ));
                }
                if let Some(testing) = &self.testing {
                    testing.on_program(self.program.as_deref().unwrap());
                }
                return false;
            }
            self.evict_changed_source_files(&changed_paths);
            let fs = self.sys.fs();
            let program_files = self.program.as_ref().expect("built").get_program().files_by_path();
            let content_mapper_watched_files: FxHashSet<Path> =
                self.content_mapper_watched_files(db).iter().map(|f| self.to_path(f)).collect();
            let mut content_mapper_config_changed = false;
            for event_path in sorted_keys(&changed_paths) {
                if self.is_directory_change(event_path) {
                    // A watched directory changed: the wildcard file set may have changed, so reload file names on
                    // the next build.
                    self.watch_set_dirty = true;
                    if changed_paths[event_path] == EventKind::DELETE
                        || self.seen_directories.contains(&self.to_path(event_path))
                    {
                        self.force_full_rebuild = true;
                    }
                    continue;
                }
                let p = self.to_path(event_path);
                if content_mapper_watched_files.contains(&p) {
                    content_mapper_config_changed = true;
                    self.force_full_rebuild = true;
                }
                if self.config.config_file.is_some()
                    && self.config.possibly_matches_file_name(event_path)
                    && !self.seen_files.contains(&p)
                {
                    // A file that matches the project but was not previously seen appeared: a structural change that
                    // requires a full rebuild, not the single-file fast path.
                    self.watch_set_dirty = true;
                    self.force_full_rebuild = true;
                    continue;
                }
                match program_files.get(&p) {
                    // Canonical mapped files must be transformed again, and supplemental paths are failed physical
                    // lookups reserved for virtual files. Neither can use single-file AST reuse.
                    Some(source_file) if !source_file.content_mapper().is_empty() => {
                        self.force_full_rebuild = true;
                    }
                    // tsrs-only: on a case-insensitive file system a rename that changes only the case keeps the
                    // file's path, so the single-file fast path would reuse the program with the old spelling (and
                    // miss TS1149 for imports that spell it the old way). An event spelled unlike the program's
                    // file reloads the file names and rebuilds. Go (at the pinned commit) has the same fast path;
                    // the tsgo nightly of 2026-07-07 rebuilds here.
                    Some(source_file)
                        if !fs.use_case_sensitive_file_names()
                            && source_file.file_name() != event_path.as_str() =>
                    {
                        self.watch_set_dirty = true;
                        self.force_full_rebuild = true;
                    }
                    // A non-source build dependency changed (a package.json or a previously-missing module path):
                    // module resolution may now differ, so the single-file fast path is unsafe.
                    None if self.seen_files.contains(&p) => self.force_full_rebuild = true,
                    Some(_) | None => {}
                }
            }
            if content_mapper_config_changed
                && let Some(project) = &self.content_mapper_project
                && project.refresh().is_err()
            {
                (self.report_diagnostic)(new_compiler_diagnostic(
                    db,
                    &diagnostics::THE_CONTENT_MAPPER_PROCESS_COULD_NOT_BE_STARTED_OR_INITIALIZED,
                    &[],
                ));
                return false;
            }
        } else if overflow {
            // Overflow: evict the entire source file cache and force a full rebuild. The fast path must not run here:
            // after clearing the cache a one-file program would present exactly one cache miss and be misread as a
            // single-file content edit, silently reusing a stale program instead of rediscovering the file graph.
            self.source_file_cache = Arc::default();
            self.watch_set_dirty = true;
            self.force_full_rebuild = true;
        } else if !has_events && !self.config_modified {
            if let Some(log) = wm.debug_log() {
                log("[watch] DoCycle: no events, skipping\n");
            }
            if let Some(testing) = &self.testing {
                testing.on_program(self.program.as_deref().unwrap());
            }
            return false;
        }

        // tsrs-only: only a cycle that builds stops the signature job (as orchestrator.rs `do_cycle`); one that returns
        // above leaves it running. Most such cycles are the events of the last build's own outputs, which come while
        // the job runs, and stopping it there left the placeholders until the next build.
        self.stop_signature_job();
        self.report_watch_status
            .report(&diagnostics::FILE_CHANGE_DETECTED_STARTING_INCREMENTAL_COMPILATION, &[]);
        if replace && self.program_ready {
            return true;
        }
        if self.do_build(db, ctx, &mut state, false).is_err() {
            // Mid-cycle watch failure; force a full rebuild on the next event
            wm.force_overflow();
        }
        false
    }

    // watcher.go:401
    fn filter_relevant_changes(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        state: &WatchState,
        changed_paths: &mut FxHashMap<String, EventKind>,
    ) {
        let use_case_sensitive_file_names = self.sys.fs().use_case_sensitive_file_names();
        let options = self.config.compiler_options();
        let mut supported_extensions =
            tsoptions::get_supported_extensions_with_json_if_resolve_json_module(
                options.as_deref(),
                &tsoptions::get_supported_extensions(
                    options.as_deref(),
                    &self.config.content_mapper_extensions(),
                ),
            );
        if !use_case_sensitive_file_names {
            for extensions in &mut supported_extensions {
                for extension in extensions {
                    *extension =
                        tspath::get_canonical_file_name(extension, use_case_sensitive_file_names);
                }
            }
        }
        let supported_extensions: Vec<Vec<&str>> = supported_extensions
            .iter()
            .map(|extensions| extensions.iter().map(String::as_str).collect())
            .collect();
        let content_mapper_watched_files: FxHashSet<Path> =
            self.content_mapper_watched_files(db).iter().map(|f| self.to_path(f)).collect();
        let opts = self.compare_paths_options();
        changed_paths.retain(|event_path, _| {
            let p = self.to_path(event_path);
            if content_mapper_watched_files.contains(&p) || self.seen_files.contains(&p) {
                return true;
            }
            if self.is_directory_change(event_path) {
                WatchManager::is_path_under_watch(state, event_path, &opts)
                    && (self.seen_directories.contains(&p)
                        || !self.config.is_excluded_directory(event_path))
            } else {
                self.emitted_files.load(&p).is_none()
                    && supported_extensions
                        .iter()
                        .any(|extensions| tspath::file_extension_is_one_of(p.as_str(), extensions))
                    && self.config.config_file.is_some()
                    && self.config.possibly_matches_file_name(event_path)
            }
        });
    }

    // watcher.go:435
    fn is_directory_change(&self, path: &str) -> bool {
        if self.sys.fs().directory_exists(path) {
            return true;
        }
        // Events do not distinguish files from directories. A former directory may
        // now be absent or a file after a coalesced update, but its dependencies
        // must still invalidate the file set and module resolutions.
        self.seen_directories.contains(&self.to_path(path))
    }

    // `first`: tsrs-only, the session's first build (`queue_files_changed_during_build`).
    fn do_build(
        &mut self,
        db: tsrs_compiler::ProgramDb<'db>,
        ctx: &Context,
        state: &mut WatchState,
        first: bool,
    ) -> Result<(), tsrs_fswatch::Error> {
        if let Some(err) = ctx.err() {
            return Err(tsrs_fswatch::Error::new(err.to_string()));
        }
        if self.config_modified {
            self.source_file_cache = Arc::default();
            self.watch_set_dirty = true;
        }

        let mut reloaded_file_names = false;
        if self.watch_set_dirty {
            if self.config.config_file.is_some()
                && self.config.wildcard_directories().is_some_and(|w| !w.is_empty())
            {
                let new_config = db.store_config(
                    self.config.reload_file_names_of_parsed_command_line(&*self.sys.fs()),
                );
                reloaded_file_names = true;
                if self.config.file_names() == new_config.file_names() {
                    self.watch_set_dirty = false;
                }
                self.config = new_config;
            } else if !self.config_modified {
                self.watch_set_dirty = false;
            }
        }

        if self.program.is_some()
            && self.program_ready
            && !self.config_modified
            && !self.watch_set_dirty
            && !self.force_full_rebuild
        {
            let cached = Arc::new(cachedvfs::from(self.sys.fs()));
            let inner_host = self.new_compiler_host(db, Arc::clone(&cached) as Arc<dyn FS>);
            let host: Arc<dyn CompilerHost<'db> + 'db> = Arc::new(WatchCompilerHost {
                db,
                inner: inner_host,
                cache: Arc::clone(&self.source_file_cache),
            });
            if self.try_update_program(host) {
                self.fast_path_builds += 1;
                let result = self.compile_and_emit(ctx);
                cached.disable_and_clear_cache();
                if let Some(err) = ctx.err() {
                    return Err(tsrs_fswatch::Error::new(err.to_string()));
                }
                self.record_config_mtimes();
                self.config_modified = false;
                self.report_watch_status.report_error_count(result.diagnostics.len());
                self.free_replaced_program();
                self.start_signature_job();
                if let Some(testing) = &self.testing {
                    testing.on_program(self.program.as_deref().unwrap());
                }
                return Ok(());
            }
            cached.disable_and_clear_cache();
        }

        let cached = Arc::new(cachedvfs::from(self.sys.fs()));
        let tfs = Arc::new(trackingvfs::FS::new(Arc::clone(&cached)));
        let inner_host = self.new_compiler_host(db, Arc::clone(&tfs) as Arc<dyn FS>);
        let host: Arc<dyn CompilerHost<'db> + 'db> = Arc::new(WatchCompilerHost {
            db,
            inner: inner_host,
            cache: Arc::clone(&self.source_file_cache),
        });

        if self.config.config_file.is_some() {
            if let Some(wildcards) = self.config.wildcard_directories() {
                for dir in wildcards.keys() {
                    tfs.add_seen_file(dir);
                }
            }
            if !reloaded_file_names
                && !self.watch_set_dirty
                && self.config.wildcard_directories().is_some_and(|w| !w.is_empty())
            {
                self.config = db.store_config(
                    self.config.reload_file_names_of_parsed_command_line(&*self.sys.fs()),
                );
            }
        }
        for path in &self.config_file_paths {
            tfs.add_seen_file(path);
        }
        for path in self.content_mapper_watched_files(db) {
            tfs.add_seen_file(&path);
        }

        let mut program_options = ProgramOptions::new(self.config, Arc::clone(&host));
        program_options.checker_regions = true;
        program_options.regions = Some(Arc::default());
        let program = match new_program(db, ctx, program_options) {
            Ok(program) => program,
            Err(err) => {
                cached.disable_and_clear_cache();
                return Err(tsrs_fswatch::Error::new(err.to_string()));
            }
        };
        self.install_program(program, host);
        if first {
            let fs = self.sys.fs();
            self.program.as_deref().unwrap().for_each_emitted_declaration_file(
                &mut |output, source_file| {
                    // Restored emit signatures confirm prior emission. Do not track these
                    // output probes as input dependencies.
                    if fs.file_exists(output) {
                        self.emitted_files.store(self.to_path(output), source_file.path().clone());
                    }
                },
            );
        }
        self.program_ready = true;
        self.full_builds += 1;

        let result = self.compile_and_emit(ctx);
        cached.disable_and_clear_cache();
        if let Some(err) = ctx.err() {
            return Err(tsrs_fswatch::Error::new(err.to_string()));
        }

        let seen = tfs.seen_files();
        self.seen_files = FxHashSet::with_capacity_and_hasher(seen.len(), FxBuildHasher);
        self.seen_directories.clear();
        for p in &seen {
            let path = self.to_path(p);
            let mut dir = path.get_directory_path();
            while self.seen_directories.insert(dir.clone()) {
                dir = dir.get_directory_path();
            }
            self.seen_files.insert(path);
        }
        self.record_config_mtimes();

        if let Err(err) = self.reconcile_watches(state, &seen) {
            self.sys.write(&format!("{}\n", err.message()));
            if first {
                self.queue_files_changed_during_build(ctx);
            }
            // tsrs-only: the build's diagnostics and status line still go out (Go returns here and prints neither);
            // the status line also flushes the output, which would otherwise hold the error until the next cycle.
            self.report_watch_status.report_error_count(result.diagnostics.len());
            return Err(err);
        }
        self.watch_set_dirty = false;
        self.config_modified = false;
        self.force_full_rebuild = false;

        let program_files = self.compiler_program().files_by_path();
        for path in self.source_file_cache.keys() {
            if !program_files.contains_key(&path) {
                self.source_file_cache.delete(&path);
            }
        }

        if first {
            self.queue_files_changed_during_build(ctx);
        }
        self.report_watch_status.report_error_count(result.diagnostics.len());
        self.free_replaced_program();
        self.start_signature_job();
        if let Some(testing) = &self.testing {
            testing.on_program(self.program.as_deref().unwrap());
        }
        Ok(())
    }

    fn record_config_paths(&mut self) {
        if !self.config_file_name.is_empty() {
            self.config_file_paths = std::iter::once(self.config_file_name.clone())
                .chain(self.config.extended_source_files())
                .collect();
        }
    }

    fn record_config_mtimes(&mut self) {
        let fs = self.sys.fs();
        self.config_mtimes = self
            .config_file_paths
            .iter()
            .filter_map(|cfg_path| fs.stat(cfg_path).map(|s| (cfg_path.clone(), s.mod_time())))
            .collect();
    }

    fn try_update_program(&mut self, host: Arc<dyn CompilerHost<'db> + 'db>) -> bool {
        let old_program = self.compiler_program();
        let mut changed_path: Option<&Path> = None;
        let mut changed_count = 0;
        for file in old_program.get_source_files() {
            if !file.content_mapper().is_empty() {
                continue;
            }
            if self.source_file_cache.load(file.path()).is_none() {
                changed_path = Some(file.path());
                changed_count += 1;
                if changed_count > 1 {
                    return false;
                }
            }
        }
        let Some(changed_path) = changed_path else {
            return false;
        };
        let (new_program, _, reused) =
            old_program.reuse_program(changed_path, Arc::clone(&host), None, None);
        if reused {
            self.install_program(new_program.unwrap(), host);
        }
        reused
    }

    // watcher.go:650
    // FastPathBuilds reports how many builds reused an existing program via the
    // UpdateProgram single-file fast path. It is intended for tests that need to
    // verify which build path was taken.
    pub fn fast_path_builds(&self) -> usize {
        self.fast_path_builds
    }

    // FullBuilds reports how many builds constructed a full program via NewProgram.
    // It is intended for tests that need to verify which build path was taken.
    pub fn full_builds(&self) -> usize {
        self.full_builds
    }

    // Publish the new snapshot before scheduling the previous program for disposal.
    fn install_program(
        &mut self,
        program: Arc<Program<'db>>,
        host: Arc<dyn CompilerHost<'db> + 'db>,
    ) {
        // Later programs can reuse the bound files through the host's cache.
        program.bind_source_files();
        let new = tsrs_incremental::new_program(
            program,
            self.program.clone(),
            tsrs_incremental::create_host(host),
            Some(std::time::Instant::now),
            self.testing.is_some(),
        );
        let old_incremental = self.program.replace(new);
        let free = move || drop(old_incremental);
        // The test harness frees in place, for deterministic runs.
        if self.testing.is_some() {
            free();
        } else {
            // A cycle that ended early (a watch error) left its free pending.
            self.free_replaced_program();
            self.free_replaced = Some(Box::new(free));
        }
    }

    // tsrs-only: while the watch waits for the next change, replaces the placeholder signatures of the program's
    // snapshot with declaration signatures (tsrs_incremental `Program::compute_placeholder_signatures`), so that
    // the next edit of a file whose declarations do not change rechecks that file instead of everything importing
    // it. The next cycle cancels the computation and waits for the chunk in progress (`stop_signature_job`). The
    // test harness leaves the placeholders, as Go does, unless the scenario asks for the job (`run_signature_job`).
    fn start_signature_job(&mut self) {
        let Some(program) = self.program.clone() else { return };
        if let Some(testing) = &self.testing {
            if testing.run_signature_job() {
                program.compute_placeholder_signatures(
                    &tsrs_compiler::Context::default(),
                    SIGNATURE_JOB_CHUNK,
                );
            }
            return;
        }
        let (ctx, cancel) = tsrs_compiler::Context::default().with_cancel();
        let wm = Arc::clone(&self.wm);
        let job = self.freer.signatures(move || {
            let start = std::time::Instant::now();
            let stored = program.compute_placeholder_signatures(&ctx, SIGNATURE_JOB_CHUNK);
            if let Some(log) = wm.debug_log() {
                let state = if ctx.err().is_some() { "canceled" } else { "done" };
                log(&format!(
                    "[watch] stored {stored} declaration signature(s) in {:?} ({state})\n",
                    start.elapsed()
                ));
            }
        });
        self.signature_job = Some((cancel, job));
    }

    fn stop_signature_job(&mut self) {
        if let Some((cancel, job)) = self.signature_job.take() {
            cancel.call();
            job.recv().expect("the signature computation panicked");
        }
    }

    // Queue the old program and its checker caches once the cycle has reported.
    // Parsed files borrow the watch session graph across updates.
    fn free_replaced_program(&mut self) {
        if let Some(free) = self.free_replaced.take() {
            self.freer.run(free);
        }
    }

    fn evict_changed_source_files(&self, changed_paths: &FxHashMap<String, EventKind>) {
        let mut changed_directories: FxHashSet<Path> = FxHashSet::default();
        for event_path in sorted_keys(changed_paths) {
            let p = self.to_path(event_path);
            if self.seen_directories.contains(&p) {
                changed_directories.insert(p.clone());
            }
            if self.source_file_cache.load(&p).is_some() {
                if let Some(log) = self.wm.debug_log() {
                    log(&format!("[watch] evicting cached source file: {p}\n"));
                }
                self.source_file_cache.delete(&p);
            }
        }
        if changed_directories.is_empty() {
            return;
        }
        self.source_file_cache.range(|path, _| {
            let mut dir = path.get_directory_path();
            loop {
                if changed_directories.contains(&dir) {
                    self.source_file_cache.delete(path);
                    break;
                }
                let parent = dir.get_directory_path();
                if dir == parent {
                    break;
                }
                dir = parent;
            }
            true
        });
    }

    // watcher.go:704
    fn prune_emitted_files(&self, program: &Program<'db>) {
        // Go's PathKey of an empty build info file name is empty; `to_path` would resolve it to the directory.
        let build_info_file_name = self.config.get_build_info_file_name();
        let build_info_path = if build_info_file_name.is_empty() {
            Path::default()
        } else {
            self.to_path(&build_info_file_name)
        };
        let options = program.options();
        self.emitted_files.retain(|output_path, source_path| {
            if source_path.is_empty() {
                return *output_path == build_info_path;
            }
            let source_file = program.get_source_file_by_path(source_path).filter(|source_file| {
                !options.no_emit.is_true()
                    && program.source_file_may_be_emitted(*source_file, false)
            });
            let Some(source_file) = source_file else {
                return false;
            };
            let paths = tsoptions::outputpaths::get_output_paths_for(
                source_file,
                &options,
                program,
                tsoptions::outputpaths::ForceEmitPaths::default(),
            );
            [
                paths.js_file_path(),
                paths.source_map_file_path(),
                paths.declaration_file_path(),
                paths.declaration_map_path(),
                paths.external_output_file_path(),
            ]
            .iter()
            .any(|path| !path.is_empty() && self.to_path(path) == *output_path)
        });
    }

    fn compile_and_emit(&self, ctx: &Context) -> tsc::CompileAndEmitResult<'db> {
        let program = self.program.as_deref().unwrap();
        let compiler_program = program.get_program();
        self.prune_emitted_files(compiler_program);
        let emitted_files = &self.emitted_files;
        let current_directory = self.sys.get_current_directory();
        let use_case_sensitive_file_names = self.sys.fs().use_case_sensitive_file_names();
        let write_file = |file_name: &str, text: &str, data: &mut WriteFileData<'db>| {
            compiler_program.host().fs().write_file(file_name, text)?;
            let source_path =
                data.source_file.map_or_default(|source_file| source_file.path().clone());
            emitted_files.store(
                tspath::to_path(file_name, current_directory, use_case_sensitive_file_names),
                source_path,
            );
            Ok(())
        };
        tsc::emit_files_and_report_errors(
            ctx,
            &EmitInput {
                sys: &*self.sys,
                program: compiler_program,
                config: self.config,
                report_diagnostic: &self.report_diagnostic,
                format_diagnostic: None,
                report_error_summary: &self.report_error_summary,
                compile_times: tsc::CompileTimes::default(),
                incremental: Some(program),
                writer: None,
                write_file: Some(&write_file),
                testing: self.testing.as_deref(),
                testing_m_times_cache: None,
            },
        )
    }

    fn content_mapper_manifest_changed(
        &self,
        changed_paths: &FxHashMap<String, EventKind>,
    ) -> bool {
        let options = self.compare_paths_options();
        let mut changed_path_keys: Option<FxHashSet<Path>> = None;
        self.config
            .content_mappers()
            .iter()
            .filter(|m| !m.package_directory.is_empty() && m.contribution_id.is_empty())
            .any(|m| {
                let keys = changed_path_keys.get_or_insert_with(|| {
                    changed_paths
                        .keys()
                        .map(|path| {
                            tspath::to_path(
                                path,
                                &options.current_directory,
                                options.use_case_sensitive_file_names,
                            )
                        })
                        .collect()
                });
                let manifest = tspath::combine_paths(&m.package_directory, &["package.json"]);
                let manifest_key = tspath::to_path(
                    &manifest,
                    &options.current_directory,
                    options.use_case_sensitive_file_names,
                );
                keys.contains(&manifest_key)
            })
    }

    // Returns true when the config could not be parsed (its errors were reported and the cycle ends).
    fn recheck_ts_config(&mut self, db: tsrs_compiler::ProgramDb<'db>, force: bool) -> bool {
        if self.config_file_name.is_empty() {
            return false;
        }
        if !force && !self.config_has_errors && !self.config_file_paths.is_empty() {
            let fs = self.sys.fs();
            let changed = self.config_file_paths.iter().any(|path| {
                let stat = fs.stat(path);
                match self.config_mtimes.get(path) {
                    None => stat.is_some(),
                    Some(old_mtime) => stat.is_none_or(|s| s.mod_time() != *old_mtime),
                }
            });
            if !changed {
                return false;
            }
        }

        let Some(config_parse_result) = self.parse_config_file(db) else {
            return true;
        };
        if self.config_has_errors {
            self.config_modified = true;
        }
        self.config_has_errors = false;
        self.config_file_paths = std::iter::once(self.config_file_name.clone())
            .chain(config_parse_result.extended_source_files())
            .collect();
        if !parsed_configs_equal(&self.config, &config_parse_result) {
            self.config_modified = true;
        }
        self.replace_content_mapper_project(config_parse_result);
        self.config = config_parse_result;
        false
    }

    fn parse_config_file(
        &mut self,
        db: tsrs_compiler::ProgramDb<'db>,
    ) -> Option<P<'db, ParsedCommandLine<'db>>> {
        let extended_config_cache = Arc::new(ExtendedConfigCache::new(db));
        let host = crate::execute::parse_config_host(&*self.sys);
        let (config_parse_result, errors) = tsrs_compiler::worker_pool().install(|| {
            tsoptions::get_parsed_command_line_of_config_file(
                db,
                &self.config_file_name,
                Some(&self.compiler_options_from_command_line),
                self.command_line_raw.as_ref(),
                &host,
                Some(&*extended_config_cache),
            )
        });
        if !errors.is_empty() {
            let error_count = errors.len();
            for e in errors {
                (self.report_diagnostic)(e);
            }
            self.config_has_errors = true;
            self.report_watch_status.report_error_count(error_count);
            return None;
        }
        self.extended_config_cache = extended_config_cache;
        config_parse_result.map(|value| db.store_config(value))
    }
}

// Go ranges over the event map; the order only matters for debug logs and the first matching reason.
fn sorted_keys(changed_paths: &FxHashMap<String, EventKind>) -> Vec<&String> {
    let mut keys: Vec<&String> = changed_paths.keys().collect();
    keys.sort();
    keys
}

// Go `w.config.ParsedConfig.Equals(configParseResult.ParsedConfig)`.
fn parsed_configs_equal<'db>(a: &ParsedCommandLine<'db>, b: &ParsedCommandLine<'db>) -> bool {
    a.parsed_config.equals(&b.parsed_config)
}
