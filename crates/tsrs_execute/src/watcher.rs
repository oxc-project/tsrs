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
    CompilerHost, Context, Program, ProgramOptions, WriteFileData, new_compiler_host_with_pnp_api,
    new_program,
};
use tsrs_contentmapper as contentmapper;
use tsrs_core::arena::Region;
use tsrs_core::collections::SyncMap;
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{CompilerOptions, P};
use tsrs_diagnostics as diagnostics;
use tsrs_fswatch::EventKind;
use tsrs_pnp::pnpapi::PnpApi;
use tsrs_tsoptions::{self as tsoptions, CompilerOptionsValue, Mapper, ParsedCommandLine};
use tsrs_vfs::{FS, cachedvfs, trackingvfs};

use crate::tsc::{
    self, CommandLineTesting, DiagnosticReporter, DiagnosticsReporter, EmitInput,
    ExtendedConfigCache, System,
};
use crate::watchmanager::{self, DirWatchSet, WatchManager, WatchState};
use crate::watchmem::{FileRegions, Freer};

#[derive(Clone, Copy)]
struct CachedSourceFile {
    file: P<SourceFile>,
    mod_time: Option<SystemTime>,
}

type SourceFileCache = Arc<SyncMap<Path, CachedSourceFile>>;

/// Go `watchCompilerHost`: the compiler host, with parsed files reused while their modification time is unchanged.
struct WatchCompilerHost {
    inner: Arc<dyn CompilerHost>,
    cache: SourceFileCache,
    // tsrs-only: each parsed file gets a region of its own (watchmem.rs).
    regions: Arc<FileRegions>,
}

impl CompilerHost for WatchCompilerHost {
    fn pnp_api(&self) -> Option<&PnpApi> {
        self.inner.pnp_api()
    }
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
    fn get_source_file(&self, opts: SourceFileParseOptions) -> Option<P<SourceFile>> {
        let info = self.inner.fs().stat(&opts.file_name);
        if let Some(cached) = self.cache.load(&opts.path)
            && let Some(info) = &info
            && info.mod_time() == cached.mod_time
        {
            return Some(cached.file);
        }
        let path = opts.path.clone();
        let size = info.as_ref().map_or(0, |info| usize::try_from(info.size()).unwrap_or(0));
        let file = self.regions.parse(size, || self.inner.get_source_file(opts));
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
    ) -> Result<contentmapper::SourceFiles, contentmapper::Error> {
        // Not cached: each full build transforms the file again. Its region lives while a snapshot's kept diagnostics
        // refer to a version of it, as for the other files (`live_files`).
        let size = self
            .inner
            .fs()
            .stat(&parse_options.file_name)
            .map_or(0, |info| usize::try_from(info.size()).unwrap_or(0));
        self.regions.parse_content_mapped(size, || {
            self.inner.get_content_mapped_source_files(parse_options, mapper)
        })
    }
    fn content_mapper_project(&self) -> Option<Arc<dyn contentmapper::Project>> {
        self.inner.content_mapper_project()
    }
    fn get_resolved_project_reference(
        &self,
        file_name: &str,
        path: Path,
    ) -> Option<P<ParsedCommandLine>> {
        self.inner.get_resolved_project_reference(file_name, path)
    }
}

// Files per declaration emit of `start_signature_job`: what a new cycle may wait for once it cancels the job.
pub(crate) const SIGNATURE_JOB_CHUNK: usize = 256;

// tsrs-only: a build's file system cache. It is disabled and cleared when this is dropped: at the end of a build that
// starts no signature job, or when the job ends (`start_signature_job`), however either ends.
struct BuildCache(Arc<cachedvfs::FS<Arc<dyn FS>>>);

impl BuildCache {
    fn new(fs: Arc<dyn FS>) -> BuildCache {
        BuildCache(Arc::new(cachedvfs::from(fs)))
    }
}

impl Drop for BuildCache {
    fn drop(&mut self) {
        self.0.disable_and_clear_cache();
    }
}

pub struct Watcher {
    sys: &'static dyn System,
    // Frees what the last `install_program` replaced, once the cycle has reported (`free_replaced_program`).
    free_replaced: Option<Box<dyn FnOnce() + Send>>,
    // The background computation of the program's placeholder signatures (`start_signature_job`).
    signature_job: Option<(tsrs_core::context::CancelFunc, std::thread::JoinHandle<()>)>,
    config_file_name: String,
    config: P<ParsedCommandLine>,
    compiler_options_from_command_line: P<CompilerOptions>,
    command_line_raw: Option<CompilerOptionsValue>,
    report_diagnostic: DiagnosticReporter<'static>,
    report_error_summary: DiagnosticsReporter<'static>,
    report_watch_status: DiagnosticReporter<'static>,
    testing: Option<&'static dyn CommandLineTesting>,

    // Created once per watch session (when enabled) and reused across cycles.
    content_mapper_host: Option<Arc<dyn contentmapper::Host>>,
    content_mapper_project: Option<Arc<dyn contentmapper::Project>>,
    // The manifest read once when the watch started, when the project is installed with Yarn
    // Plug'n'Play. Probing for it per host build would stat the project's ancestors on every cycle,
    // and an idle watch must not touch the file system.
    pnp_api: Option<Arc<PnpApi>>,
    manifest_paths: Option<[String; 2]>,

    program: Option<Arc<tsrs_incremental::Program>>,
    extended_config_cache: Arc<ExtendedConfigCache>,
    config_modified: bool,
    config_has_errors: bool,
    config_file_paths: Vec<String>,

    source_file_cache: SourceFileCache,
    // tsrs-only (watchmem.rs): the regions of the parsed files, the files of the last full build (the programs
    // updated from it share its processed-file data, which refers to them), and the thread that frees what the
    // session no longer uses.
    file_regions: Arc<FileRegions>,
    full_build_files: Vec<P<SourceFile>>,
    // What the file loader allocated for the last full build (resolutions, include reasons, processed-file data),
    // freed after the data the programs updated from it share (`install_program`).
    full_build_regions: Option<Arc<tsrs_compiler::ProgramRegions>>,
    // The region of `config` (none for the session's first config or one with content mappers, which are kept), and that
    // of the last full build's config, which the programs updated from that build share.
    config_region: Option<Region>,
    full_build_config_region: Option<Region>,
    // The diagnostics the current snapshot keeps from the cycles before (`install_program`).
    snapshot_diagnostics: Option<Region>,
    freer: Freer,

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

impl tsc::Watcher for Watcher {
    fn do_cycle(&mut self, ctx: &Context) {
        Watcher::do_cycle(self, ctx);
    }
}

/// Go `createWatcher` + `start`. Without the test harness this blocks, running cycles until ctx is cancelled.
pub(crate) fn run_watcher(
    ctx: &Context,
    sys: &'static dyn System,
    pnp_api: Option<Arc<PnpApi>>,
    config: P<ParsedCommandLine>,
    compiler_options_from_command_line: P<CompilerOptions>,
    command_line_raw: Option<CompilerOptionsValue>,
    report_diagnostic: DiagnosticReporter<'static>,
    report_error_summary: DiagnosticsReporter<'static>,
    testing: Option<&'static dyn CommandLineTesting>,
    backend: Option<Arc<dyn watchmanager::WatchBackend>>,
) -> Option<Box<Watcher>> {
    // TSRS_MEM_SPLIT: the file watcher's threads start before the first build, so no report walks the allocator.
    tsrs_core::memsplit::set_watch_session();
    let writer: tsc::SyncWriter = Arc::new(move |t: &str| sys.write(t));
    let fs = sys.fs();
    let wm =
        WatchManager::new(Arc::clone(&writer), Box::new(move |d: &str| fs.directory_exists(d)));
    if testing.is_none()
        && sys.get_environment_variable("TS_WATCH_DEBUG").is_some_and(|v| !v.is_empty())
    {
        // Each line at once: stdout is block-buffered, and the next status line can be an edit away.
        wm.set_debug_log(Arc::new(move |t: &str| {
            sys.write(t);
            sys.flush();
        }));
    }
    if let Some(backend) = backend {
        WatchManager::set_backend(&mut wm.lock(), backend);
    }
    let options = config.compiler_options().unwrap();
    tsrs_compiler::bind_in_file_regions();
    let mut w = Box::new(Watcher {
        sys,
        manifest_paths: pnp_api.as_ref().map(|api| api.manifest_paths()),
        pnp_api,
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
            &options,
            testing.map(|t| t as &dyn CommandLineTesting),
        ),
        testing,
        content_mapper_host: None,
        content_mapper_project: None,
        program: None,
        extended_config_cache: Arc::new(ExtendedConfigCache::for_watch()),
        config_modified: false,
        config_has_errors: false,
        config_file_paths: Vec::new(),
        source_file_cache: Arc::default(),
        file_regions: Arc::default(),
        full_build_files: Vec::new(),
        full_build_regions: None,
        config_region: None,
        full_build_config_region: None,
        snapshot_diagnostics: None,
        freer: Freer::new(testing.is_some()),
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
    w.start(ctx);
    if testing.is_some() {
        return Some(w);
    }
    let wm = Arc::clone(&w.wm);
    w.freer.after_cycle();
    wm.run_loop(ctx, |ctx| {
        w.do_cycle(ctx);
        w.freer.after_cycle();
    });
    // The session ended (ctx was cancelled). Go's content mapper host closes itself with the context.
    w.stop_signature_job();
    drop(tsc::ContentMapperCloser {
        host: w.content_mapper_host.take(),
        project: w.content_mapper_project.take(),
    });
    None
}

impl Watcher {
    fn start(&mut self, ctx: &Context) {
        self.content_mapper_host =
            tsc::new_content_mapper_host(ctx, self.sys, &self.config.compiler_options().unwrap());
        self.replace_content_mapper_project(self.config);
        let wm = Arc::clone(&self.wm);
        let mut state = wm.lock();
        let host = self.new_compiler_host(self.sys.fs());
        self.program = tsrs_incremental::read_build_info_program(
            self.config,
            &*tsrs_incremental::new_build_info_reader(Arc::clone(&host)),
            &*host,
        );

        if !self.config_file_name.is_empty() {
            self.config_file_paths = std::iter::once(self.config_file_name.clone())
                .chain(self.config.extended_source_files())
                .collect();
        }
        if self.testing.is_none() {
            wm.ensure_default_backend(&mut state);
        }
        (self.report_watch_status)(new_compiler_diagnostic(
            &diagnostics::STARTING_COMPILATION_IN_WATCH_MODE,
            &[],
        ));
        self.watch_set_dirty = true;
        if self.do_build(ctx, &mut state, true).is_err() {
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

    fn new_compiler_host(&self, fs: Arc<dyn FS>) -> Arc<dyn CompilerHost> {
        // A watched project that Yarn installed with Plug'n'Play resolves through its manifest, and
        // the packages the manifest points at are read out of their archives.
        let (fs, pnp_api): (Arc<dyn FS>, Option<Arc<PnpApi>>) = match &self.pnp_api {
            Some(pnp_api) => (Arc::new(tsrs_pnp::pnpvfs_from(fs)), Some(Arc::clone(pnp_api))),
            None => (fs, None),
        };
        new_compiler_host_with_pnp_api(
            self.sys.get_current_directory(),
            fs,
            self.sys.default_library_path(),
            Some(Arc::clone(&self.extended_config_cache)
                as Arc<dyn tsoptions::ExtendedConfigCache + Send>),
            pnp_api,
            Some(crate::execute::get_trace_from_sys(self.sys, self.testing)),
            self.content_mapper_project.clone(),
        )
    }

    fn replace_content_mapper_project(&mut self, config: P<ParsedCommandLine>) {
        if self.content_mapper_host.is_none() {
            return;
        }
        let project =
            crate::execute::get_content_mapper_project(self.content_mapper_host.as_ref(), config);
        if let Some(old) = self.content_mapper_project.take() {
            let _ = old.close();
        }
        self.content_mapper_project = project;
    }

    fn content_mapper_watched_files(&self) -> Vec<String> {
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
                        &err,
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

    pub fn compiler_program(&self) -> &Arc<Program> {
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
        if let Some([loader, _]) = &self.manifest_paths {
            let dir = tspath::get_directory_path(loader);
            desired_dirs.entry(fs.realpath(&dir)).or_insert(false);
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
    fn do_cycle(&mut self, ctx: &Context) {
        let wm = Arc::clone(&self.wm);
        let mut state = wm.lock();
        if ctx.is_canceled() {
            return;
        }

        let (mut changed_paths, overflow) = wm.drain_events();
        let has_events = !changed_paths.is_empty() || overflow;

        let pnp_changed = self.manifest_paths.as_ref().is_some_and(|paths| {
            overflow || paths.iter().any(|path| changed_paths.contains_key(path))
        });
        if pnp_changed {
            let [loader, _] = self.manifest_paths.as_ref().unwrap();
            let directory = tspath::get_directory_path(loader);
            self.pnp_api = tsrs_pnp::pnp::init_pnp_api(self.sys.fs(), &directory).map(Arc::new);
            self.config_modified = true;
        }
        let manifest_changed = pnp_changed || self.content_mapper_manifest_changed(&changed_paths);
        if self.recheck_ts_config(manifest_changed) {
            return;
        }

        if has_events && !overflow && !self.config_modified {
            // Filter fswatch events against known dependencies
            let event_count = changed_paths.len();
            self.filter_relevant_changes(&state, &mut changed_paths);
            if changed_paths.is_empty() {
                if let Some(log) = wm.debug_log() {
                    log(&format!(
                        "[watch] DoCycle: {event_count} event(s) not relevant to compilation, skipping rebuild\n"
                    ));
                }
                if let Some(testing) = self.testing {
                    testing.on_program(self.program.as_ref().unwrap());
                }
                return;
            }
            self.evict_changed_source_files(&changed_paths);
            let fs = self.sys.fs();
            let program = Arc::clone(self.compiler_program());
            let program_files = program.files_by_path();
            let content_mapper_watched_files: FxHashSet<Path> =
                self.content_mapper_watched_files().iter().map(|f| self.to_path(f)).collect();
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
                    &diagnostics::THE_CONTENT_MAPPER_PROCESS_COULD_NOT_BE_STARTED_OR_INITIALIZED,
                    &[],
                ));
                return;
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
            if let Some(testing) = self.testing {
                testing.on_program(self.program.as_ref().unwrap());
            }
            return;
        }

        // tsrs-only: only a cycle that builds stops the signature job (as orchestrator.rs `do_cycle`); one that returns
        // above leaves it running. Most such cycles are the events of the last build's own outputs, which come while
        // the job runs, and stopping it there left the placeholders until the next build.
        self.stop_signature_job();
        self.report_status(|| {
            new_compiler_diagnostic(
                &diagnostics::FILE_CHANGE_DETECTED_STARTING_INCREMENTAL_COMPILATION,
                &[],
            )
        });
        if self.do_build(ctx, &mut state, false).is_err() {
            // Mid-cycle watch failure; force a full rebuild on the next event
            wm.force_overflow();
        }
    }

    // watcher.go:401
    fn filter_relevant_changes(
        &self,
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
            self.content_mapper_watched_files().iter().map(|f| self.to_path(f)).collect();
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
                reloaded_file_names = true;
                if !self.reload_config_file_names() {
                    self.watch_set_dirty = false;
                }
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
            let cached = BuildCache::new(self.sys.fs());
            let inner_host = self.new_compiler_host(Arc::clone(&cached.0) as Arc<dyn FS>);
            let host: Arc<dyn CompilerHost> = Arc::new(WatchCompilerHost {
                inner: inner_host,
                cache: Arc::clone(&self.source_file_cache),
                regions: Arc::clone(&self.file_regions),
            });
            if self.try_update_program(host) {
                self.fast_path_builds += 1;
                let result = self.compile_and_emit(ctx);
                if let Some(err) = ctx.err() {
                    return Err(tsrs_fswatch::Error::new(err.to_string()));
                }
                self.record_config_mtimes();
                self.config_modified = false;
                self.report_error_count(result.diagnostics.len());
                self.free_replaced_program();
                self.start_signature_job(cached);
                if let Some(testing) = self.testing {
                    testing.on_program(self.program.as_ref().unwrap());
                }
                return Ok(());
            }
        }

        let cached = BuildCache::new(self.sys.fs());
        let tfs = Arc::new(trackingvfs::FS::new(Arc::clone(&cached.0)));
        let inner_host = self.new_compiler_host(Arc::clone(&tfs) as Arc<dyn FS>);
        let host: Arc<dyn CompilerHost> = Arc::new(WatchCompilerHost {
            inner: inner_host,
            cache: Arc::clone(&self.source_file_cache),
            regions: Arc::clone(&self.file_regions),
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
                self.reload_config_file_names();
            }
        }
        for path in &self.config_file_paths {
            tfs.add_seen_file(path);
        }
        for path in self.content_mapper_watched_files() {
            tfs.add_seen_file(&path);
        }

        let mut program_options = ProgramOptions::new(self.config, Arc::clone(&host));
        program_options.suggestions = false;
        // Each cycle replaces the program; its checkers' regions are freed with it (`install_program`), and what the
        // file loader allocates with the data the programs updated from it share.
        program_options.checker_regions = true;
        // The harness reads diagnostics of programs that are freed (`install_program`).
        program_options.checker_diagnostic_regions = self.testing.is_none();
        let regions = Arc::new(tsrs_compiler::ProgramRegions::default());
        program_options.regions = Some(Arc::clone(&regions));
        let program = match new_program(ctx, program_options) {
            Ok(program) => program,
            Err(err) => return Err(tsrs_fswatch::Error::new(err.to_string())),
        };
        self.install_program(program, host, Some(regions));
        if !self.program_ready {
            let fs = self.sys.fs();
            self.program.as_ref().unwrap().for_each_emitted_declaration_file(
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
            self.report_error_count(result.diagnostics.len());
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
        self.report_error_count(result.diagnostics.len());
        self.free_replaced_program();
        self.start_signature_job(cached);
        if let Some(testing) = self.testing {
            testing.on_program(self.program.as_ref().unwrap());
        }
        Ok(())
    }

    // Matches the config's file specs again. Returns whether that changed the root files.
    // tsrs-only (Go's GC): the reloaded config gets a region of its own. Each has the whole list of root files, so a
    // session would otherwise keep one list for every file added or removed.
    fn reload_config_file_names(&mut self) -> bool {
        let new_config = self.config.reload_file_names_of_parsed_command_line(&*self.sys.fs());
        let changed = self.config.file_names() != new_config.file_names();
        let (config, region) = crate::watchmem::config_in_region(new_config);
        self.config = config;
        // The programs of the last full build may still use the replaced config: they hold its region too.
        self.config_region = Some(region);
        changed
    }

    fn record_config_mtimes(&mut self) {
        let fs = self.sys.fs();
        self.config_mtimes = self
            .config_file_paths
            .iter()
            .filter_map(|cfg_path| fs.stat(cfg_path).map(|s| (cfg_path.clone(), s.mod_time())))
            .collect();
    }

    fn report_error_count(&self, error_count: usize) {
        self.report_status(|| {
            if error_count == 1 {
                new_compiler_diagnostic(&diagnostics::FOUND_1_ERROR_WATCHING_FOR_FILE_CHANGES, &[])
            } else {
                new_compiler_diagnostic(
                    &diagnostics::FOUND_0_ERRORS_WATCHING_FOR_FILE_CHANGES,
                    &[&error_count],
                )
            }
        });
    }

    // tsrs-only: reports a status message made in a region freed right after (the reporter writes it out and keeps
    // nothing); the two of each cycle would otherwise stay in the thread arena.
    fn report_status(&self, make: impl FnOnce() -> P<tsrs_ast::Diagnostic>) {
        let region = Region::new_scratch(4 << 10);
        let diagnostic = {
            let _route = region.route_diagnostics();
            make()
        };
        (self.report_watch_status)(diagnostic);
    }

    fn try_update_program(&mut self, host: Arc<dyn CompilerHost>) -> bool {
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
            self.install_program(new_program.unwrap(), host, None);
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

    // tsrs-only: the current config, for tests of what a reload keeps.
    pub fn config(&self) -> P<ParsedCommandLine> {
        self.config
    }

    // tsrs-only (Go's GC): makes `program` the current one and frees the compiler program it replaces, with its
    // checkers, once the new incremental program has taken what it keeps of the old snapshot (plain data, and
    // diagnostics, which it copies to a region of its own: the old program's checkers made some in theirs). A full
    // build also frees the data the programs since the previous full build shared (`update_program` hands it on).
    // Then the regions of the files nothing refers to any more (watchmem.rs).
    // `full_build_regions`: the file loader's regions of a full build (`None` for a program updated from the current one).
    fn install_program(
        &mut self,
        program: Arc<Program>,
        host: Arc<dyn CompilerHost>,
        full_build_regions: Option<Arc<tsrs_compiler::ProgramRegions>>,
    ) {
        let full_build = full_build_regions.is_some();
        // Bind before any checker exists: single-threaded, the first checker would bind the files in its region, and
        // later programs reuse the cached files.
        program.bind_source_files();
        // The harness reads the old snapshot's diagnostics, which the new one shares (`copy_diagnostics`).
        let snapshot_diagnostics = self.testing.is_none().then(|| Region::new_scratch(64 << 10));
        let new = {
            // The diagnostics the snapshot recomputes for the new program (`repopulate_diagnostics_of_file`).
            let _route = snapshot_diagnostics.as_ref().map(Region::route_diagnostics);
            tsrs_incremental::new_program(
                program,
                self.program.as_deref(),
                tsrs_incremental::create_host(host),
                Some(std::time::Instant::now),
                self.testing.is_some(),
            )
        };
        if let Some(region) = &snapshot_diagnostics {
            let _scope = region.enter();
            new.copy_diagnostics();
        }
        let old_snapshot_diagnostics =
            std::mem::replace(&mut self.snapshot_diagnostics, snapshot_diagnostics);
        let old_incremental = self.program.replace(new);
        let old = old_incremental.as_ref().and_then(|old| old.compiler_program().cloned());
        if self.testing.is_none()
            && let Some(old_incremental) = old_incremental
        {
            // SAFETY: `new` was created from it, and nothing else holds it: the watcher's only reference was
            // `self.program`, and the signature job, which reads the current program, is stopped during a cycle. Both
            // incremental programs are made on this thread (`install_program`).
            unsafe { tsrs_incremental::Program::free_replaced(old_incremental) };
        }
        let (old_regions, old_config_region) = if full_build {
            self.full_build_files = self.compiler_program().get_source_files().to_vec();
            (
                std::mem::replace(&mut self.full_build_regions, full_build_regions),
                std::mem::replace(&mut self.full_build_config_region, self.config_region.clone()),
            )
        } else {
            (None, None)
        };
        let dead_files =
            self.file_regions.take_unreachable(&self.live_files(self.program.as_ref().unwrap()));
        let free = move || {
            // The last reference: the watcher's was `self.program`'s, and the signature job, which has one while it runs,
            // is stopped during a cycle. The program's checkers go with it.
            drop(old);
            // The snapshot that kept them is gone, and the new one keeps copies.
            drop(old_snapshot_diagnostics);
            // The programs that referred to these files are freed (above, or by earlier jobs), and nothing that is
            // read again does (`live_files`).
            drop(dead_files);
            // Last: the programs above point into them (the programs hold the set too).
            drop(old_regions);
            drop(old_config_region);
        };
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
    // `cached`: the file system cache of the program's build. The declaration emit looks up files for each module
    // specifier it makes, most of which the build looked up too.
    fn start_signature_job(&mut self, cached: BuildCache) {
        let Some(program) = self.program.clone() else { return };
        if let Some(testing) = self.testing {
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
        // When one checker has all of the files, their declarations are emitted on this thread: it needs a checker
        // thread's stack.
        let job = std::thread::Builder::new()
            .name("tsrs-signatures".to_string())
            .stack_size(512 << 20)
            .spawn(move || {
                let start = std::time::Instant::now();
                let stored = program.compute_placeholder_signatures(&ctx, SIGNATURE_JOB_CHUNK);
                drop(cached);
                if let Some(log) = wm.debug_log() {
                    let state = if ctx.err().is_some() { "canceled" } else { "done" };
                    log(&format!(
                        "[watch] stored {stored} declaration signature(s) in {:?} ({state})\n",
                        start.elapsed()
                    ));
                }
            })
            .expect("failed to spawn a thread");
        self.signature_job = Some((cancel, job));
    }

    fn stop_signature_job(&mut self) {
        if let Some((cancel, job)) = self.signature_job.take() {
            cancel.call();
            job.join().expect("the signature computation panicked");
        }
    }

    // Freeing a large program's checker regions takes a while (~150 ms on a 9k-file project) and nothing waits for it,
    // so it runs on the free thread (watchmem.rs `Freer`), queued once the cycle has reported instead of beside the
    // rest of the cycle.
    fn free_replaced_program(&mut self) {
        if let Some(free) = self.free_replaced.take() {
            self.freer.run(free);
        }
    }

    // The files whose regions must live on: those the cache can hand out again, the current program's, the last full
    // build's (its processed-file data, which the current program shares, refers to them), and those the
    // diagnostics the new snapshot copied from the old one refer to. The old incremental program also refers to
    // older files, but nothing reads it again.
    fn live_files(&self, program: &tsrs_incremental::Program) -> FxHashSet<usize> {
        let mut live = FxHashSet::default();
        self.source_file_cache.range(|_, cached| {
            live.insert(cached.file.addr());
            true
        });
        live.extend(self.full_build_files.iter().map(|f| f.addr()));
        if let Some(compiler_program) = program.compiler_program() {
            live.extend(compiler_program.get_source_files().iter().map(|f| f.addr()));
        }
        program.for_each_diagnostic_file(&mut |f| {
            live.insert(f.addr());
        });
        live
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
    fn prune_emitted_files(&self, program: &Program) {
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
                &**program,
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

    fn compile_and_emit(&self, ctx: &Context) -> tsc::CompileAndEmitResult {
        let program = self.program.as_deref().unwrap();
        let compiler_program = program.get_program();
        self.prune_emitted_files(compiler_program);
        let emitted_files = &self.emitted_files;
        let current_directory = self.sys.get_current_directory();
        let use_case_sensitive_file_names = self.sys.fs().use_case_sensitive_file_names();
        let write_file = |file_name: &str, text: &str, data: &mut WriteFileData| {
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
                sys: self.sys,
                program: compiler_program,
                config: self.config,
                report_diagnostic: &self.report_diagnostic,
                format_diagnostic: None,
                report_error_summary: &self.report_error_summary,
                compile_times: tsc::CompileTimes::default(),
                incremental: Some(program),
                writer: None,
                write_file: Some(&write_file),
                testing: self.testing,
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
    fn recheck_ts_config(&mut self, force: bool) -> bool {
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

        let Some(config_parse_result) = self.parse_config_file() else {
            return true;
        };
        let (config_parse_result, config_region) =
            crate::watchmem::parsed_config_in_region(config_parse_result);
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
        // As in `reload_config_file_names`.
        self.config_region = config_region;
        false
    }

    fn parse_config_file(&mut self) -> Option<ParsedCommandLine> {
        let extended_config_cache = Arc::new(ExtendedConfigCache::for_watch());
        let host = crate::execute::SysParseConfigHost::for_watch(self.sys, self.pnp_api.clone());
        let (config_parse_result, errors) = tsrs_compiler::worker_pool().install(|| {
            tsoptions::get_parsed_command_line_of_config_file(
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
            self.report_error_count(error_count);
            return None;
        }
        self.extended_config_cache = extended_config_cache;
        config_parse_result
    }
}

// Go ranges over the event map; the order only matters for debug logs and the first matching reason.
fn sorted_keys(changed_paths: &FxHashMap<String, EventKind>) -> Vec<&String> {
    let mut keys: Vec<&String> = changed_paths.keys().collect();
    keys.sort();
    keys
}

// Go `w.config.ParsedConfig.Equals(configParseResult.ParsedConfig)`.
fn parsed_configs_equal(a: &ParsedCommandLine, b: &ParsedCommandLine) -> bool {
    a.parsed_config.equals(&b.parsed_config)
}
