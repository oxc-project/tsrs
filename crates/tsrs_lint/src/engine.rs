//! Program construction and headless lint execution.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use rustc_hash::{FxHashMap, FxHashSet};

use tsrs_ast::{Diagnostic as TsDiagnostic, SourceFile, SourceFileParseOptions};
use tsrs_compiler::{CompilerHost, Context, Program, ProgramOptions};
use tsrs_contentmapper as contentmapper;
use tsrs_core::collections::OrderedMap;
use tsrs_core::json::Value;
use tsrs_core::tspath;
use tsrs_core::{
    CompilerOptions, JsxEmit, Locale, ModuleKind, ModuleResolutionKind, P, ScriptTarget, Tristate,
};
use tsrs_module::Resolver;
use tsrs_spanmap::{Kind as SegmentKind, Segment};
use tsrs_tsoptions::{
    ExtendedConfigCache, ExtendedConfigCacheEntry, ParseConfigHost, ParsedCommandLine,
};
use tsrs_vfs::{FS, bundled, cachedvfs, osvfs, wrapvfs};

use crate::incremental;
use crate::payload::{ConfiguredRule, Payload};
use crate::protocol::{self, Diagnostic, MessageType, Range, RuleMessage};
use crate::rule::{RuleContext, visit_lint_nodes};

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub fix: bool,
    pub fix_suggestions: bool,
    pub debug_timings: bool,
    pub suppress_program_diagnostics: bool,
    /// tsc's `--runExternalCode`: tsconfig `contentMappers` are kept and their mapper processes run.
    pub run_external_code: bool,
}

#[derive(Default)]
struct RequestRegions {
    loaders: Arc<tsrs_compiler::ProgramRegions>,
}

#[derive(Default)]
struct SharedRegions(Mutex<Vec<tsrs_core::arena::Region>>);

impl Drop for SharedRegions {
    fn drop(&mut self) {
        let mut regions = std::mem::take(self.0.get_mut().unwrap());
        if regions.len() <= 1 {
            drop(regions);
            return;
        }
        let pool = tsrs_compiler::worker_pool();
        let workers = pool.current_num_threads();
        if workers <= 1 {
            drop(regions);
            return;
        }
        let chunk_size = regions.len().div_ceil(workers);
        let mut chunks = Vec::with_capacity(workers);
        while !regions.is_empty() {
            let split = regions.len().saturating_sub(chunk_size);
            chunks.push(regions.split_off(split));
        }
        pool.scope(|scope| {
            for chunk in chunks {
                scope.spawn(move |_| drop(chunk));
            }
        });
    }
}

/// What the programs of one request share, as the projects of a `tsc -b` do. Each value is made once, in a registered
/// region of its own kept until the request ends, so what it fills lazily goes there too (`arena::enter_owner`).
#[derive(Default)]
struct Shared {
    // By the name asked for, which is absolute: a command line keeps the spelling it was parsed from.
    references: tsrs_core::collections::SyncMap<String, Option<P<ParsedCommandLine>>>,
    files: tsrs_core::collections::SyncMap<SourceFileParseOptions, Option<P<SourceFile>>>,
    files_in_flight: Mutex<FxHashMap<SourceFileParseOptions, Arc<Mutex<()>>>>,
    extended_configs: tsrs_core::collections::SyncMap<tspath::Path, P<ExtendedConfigCacheEntry>>,
    package_json_cache: OnceLock<P<tsrs_module::packagejson::InfoCache>>,
    // Module resolutions, one cache per set of resolution inputs (`Shared::module_resolution_cache`).
    module_resolutions:
        tsrs_core::collections::SyncMap<String, Arc<tsrs_module::SharedModuleResolutionCache>>,
    type_directives: Mutex<FxHashMap<String, TypeDirectives>>,
    regions: SharedRegions,
}

impl Shared {
    fn keep<T>(&self, first_chunk: usize, make: impl FnOnce() -> T) -> T {
        // Large slabs keep request-scoped data out of the standard slabs short-lived program regions share.
        let region = tsrs_core::arena::Region::new_in_large_slabs(first_chunk);
        let _scope = region.enter();
        let value = make();
        region.trim();
        self.regions.0.lock().unwrap().push(region);
        value
    }

    fn keep_option<T>(&self, first_chunk: usize, make: impl FnOnce() -> Option<T>) -> Option<T> {
        let region = tsrs_core::arena::Region::new_in_large_slabs(first_chunk);
        let value = {
            let _scope = region.enter();
            make()
        }?;
        region.trim();
        self.regions.0.lock().unwrap().push(region);
        Some(value)
    }

    fn package_json_cache(&self, cwd: &str, fs: &dyn FS) -> P<tsrs_module::packagejson::InfoCache> {
        *self.package_json_cache.get_or_init(|| {
            self.keep(0, || {
                P::new(tsrs_module::packagejson::new_info_cache(
                    cwd,
                    fs.use_case_sensitive_file_names(),
                ))
            })
        })
    }
}

impl Shared {
    /// The module resolutions of the programs whose resolution inputs match these: the same
    /// `tsrs_module::module_resolution_inputs_key` and the same project references, whose redirects change what a
    /// resolution finds. Their entries live in the cache's own region, so they outlive the program that resolved
    /// them.
    fn module_resolution_cache(
        &self,
        options: &tsrs_module::ResolverOptions<'_>,
        references: &str,
    ) -> Arc<tsrs_module::SharedModuleResolutionCache> {
        let key = format!("{references}\n{}", tsrs_module::module_resolution_inputs_key(options));
        if let Some(cache) = self.module_resolutions.load(&key) {
            return cache;
        }
        self.module_resolutions.load_or_store(key, Arc::default()).0
    }
}

/// Whether programs share module resolutions (`Shared::module_resolution_cache`); `TSRS_LINT_SHARE_RESOLUTION=0`
/// turns it off.
fn share_module_resolution() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("TSRS_LINT_SHARE_RESOLUTION").is_none_or(|value| value != "0")
    })
}

impl ExtendedConfigCache for Shared {
    fn get_extended_config(
        &self,
        file_name: &str,
        path: &tspath::Path,
        resolution_stack: &[tspath::Path],
        host: &dyn ParseConfigHost,
    ) -> P<ExtendedConfigCacheEntry> {
        if let Some(entry) = self.extended_configs.load(path) {
            return entry;
        }
        let entry = self.keep(0, || {
            tsrs_tsoptions::parse_extended_config(
                file_name,
                path.clone(),
                resolution_stack,
                host,
                Some(self),
            )
        });
        self.extended_configs.load_or_store(path.clone(), entry).0
    }
}

struct Host {
    host: Arc<dyn CompilerHost>,
    shared: Arc<Shared>,
    config: P<ParsedCommandLine>,
    content_mapper_project: Option<Arc<dyn contentmapper::Project>>,
    /// Keep imported non-declaration files in this program's loader regions so a pre-run inferred program does not
    /// pin another program's TypeScript sources in `Shared::files` across programs.
    keep_non_root_ts_local: bool,
}

impl CompilerHost for Host {
    fn fs(&self) -> &dyn FS {
        self.host.fs()
    }
    fn default_library_path(&self) -> &str {
        self.host.default_library_path()
    }
    fn get_current_directory(&self) -> &str {
        self.host.get_current_directory()
    }
    fn trace(&self, msg: &'static tsrs_diagnostics::Message, args: &[&dyn std::fmt::Display]) {
        self.host.trace(msg, args);
    }
    fn get_source_file(&self, opts: SourceFileParseOptions) -> Option<P<SourceFile>> {
        // A program's own source files go to its loader regions and are freed with it, so a request over many
        // disjoint projects never holds all of their trees at once. Only what a program reaches outside its roots
        // (declarations, other projects' sources) is kept for the request.
        if !tspath::is_declaration_file_name(&opts.file_name)
            && (self.keep_non_root_ts_local
                || self.config.file_names_by_path().contains_key(&opts.path))
        {
            return self.host.get_source_file(opts);
        }
        if let Some(file) = self.shared.files.load(&opts) {
            return file;
        }
        // Singleflight per parse key so concurrent programs do not parse, bind, and retain duplicate regions.
        let slot = {
            let mut in_flight = self.shared.files_in_flight.lock().unwrap();
            if let Some(file) = self.shared.files.load(&opts) {
                return file;
            }
            Arc::clone(in_flight.entry(opts.clone()).or_default())
        };
        let _guard = slot.lock().unwrap();
        if let Some(file) = self.shared.files.load(&opts) {
            return file;
        }
        // Text, tree and binder data take about 8 times the text (fileregions.rs).
        let size = self
            .fs()
            .stat(&opts.file_name)
            .map_or(0, |info| usize::try_from(info.size()).unwrap_or(0));
        let file = self.shared.keep_option(
            size.saturating_mul(10).saturating_add(4 << 10).min(64 << 20),
            || {
                // Never as a root of the asking program: a root may get a file region (fileregions.rs), which that
                // program frees, and this file outlives it.
                // Bound here, in its region: a program that bound it later would bind it in a region of its own.
                tsrs_compiler::fileregions::parse_task(false, None, || {
                    self.host.get_source_file(opts.clone())
                })
                .inspect(|&f| tsrs_binder::bind_source_file(f))
            },
        );
        self.shared.files.store(opts.clone(), file);
        self.shared.files_in_flight.lock().unwrap().remove(&opts);
        file
    }
    fn get_content_mapped_source_files(
        &self,
        parse_options: SourceFileParseOptions,
        mapper: &contentmapper::Mapper,
    ) -> Result<contentmapper::SourceFiles, contentmapper::Error> {
        tsrs_compiler::get_content_mapped_source_files_with(
            self.fs(),
            self.content_mapper_project.as_deref(),
            parse_options,
            mapper,
        )
    }
    fn content_mapper_project(&self) -> Option<Arc<dyn contentmapper::Project>> {
        self.content_mapper_project.clone()
    }
    fn get_resolved_project_reference(
        &self,
        file_name: &str,
        path: tspath::Path,
    ) -> Option<P<ParsedCommandLine>> {
        // A reference cycle back to the root config must return the root's own command line so project-reference
        // bookkeeping and address-keyed content mappers agree on its identity, as the language server's registry does.
        if self
            .config
            .config_file
            .is_some_and(|config_file| config_file.source_file.path() == &path)
        {
            return Some(self.config);
        }
        if let Some(config) = self.shared.references.load(file_name) {
            return config;
        }
        let host = ReferenceConfigHost(&*self.host);
        let config = self
            .shared
            .keep(0, || parse_config(file_name, None, &host, &self.shared).0.map(P::new));
        self.shared.references.load_or_store(file_name.into(), config).0
    }
}

// What `Host` parses the configs of referenced projects with.
struct ReferenceConfigHost<'a>(&'a dyn CompilerHost);

impl ParseConfigHost for ReferenceConfigHost<'_> {
    fn fs(&self) -> &dyn FS {
        self.0.fs()
    }
    fn get_current_directory(&self) -> &str {
        self.0.get_current_directory()
    }
}

pub struct ConfigHost {
    fs: Arc<dyn FS>,
    cwd: String,
    // The command-line options every tsconfig is parsed with.
    existing_options: Option<CompilerOptions>,
    shared: Arc<Shared>,
    incremental: Option<incremental::Settings>,
    scan_clock: tsrs_incremental::SnapshotClock,
    recording_fs: Option<Arc<tsrs_incremental::StatRecordingFS<Arc<dyn FS>>>>,
}

impl ConfigHost {
    pub fn new(fs: Arc<dyn FS>, cwd: String) -> Self {
        Self {
            fs,
            cwd,
            existing_options: None,
            shared: Arc::default(),
            incremental: None,
            scan_clock: tsrs_incremental::SnapshotClock::now(),
            recording_fs: None,
        }
    }
}

impl ParseConfigHost for ConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &str {
        &self.cwd
    }
}

/// The request's `source_overrides`, found by any spelling of their paths, as tsgolint's `overlayFS` finds them.
struct SourceOverrides {
    // By canonical path: the normalized path as the client spelled it, and the text.
    files: BTreeMap<String, (String, String)>,
    use_case_sensitive_file_names: bool,
}

impl SourceOverrides {
    fn new(
        overrides: &OrderedMap<String, String>,
        use_case_sensitive_file_names: bool,
    ) -> SourceOverrides {
        let files = overrides
            .iter()
            .map(|(path, text)| {
                let path = tspath::normalize_path(path);
                let key = tspath::get_canonical_file_name(&path, use_case_sensitive_file_names);
                (key, (path, text.clone()))
            })
            .collect();
        SourceOverrides { files, use_case_sensitive_file_names }
    }

    fn canonical(&self, path: &str) -> String {
        tspath::get_canonical_file_name(path, self.use_case_sensitive_file_names)
    }

    fn get(&self, path: &str) -> Option<&str> {
        if self.files.is_empty() {
            return None;
        }
        self.files.get(&self.canonical(path)).map(|(_, text)| text.as_str())
    }

    /// The paths of the files below `directory`, relative to it.
    fn below(&self, directory: &str) -> impl Iterator<Item = &str> {
        let prefix = if self.files.is_empty() {
            String::new()
        } else {
            let directory = tspath::normalize_path(directory);
            self.canonical(&format!("{}/", directory.trim_end_matches('/')))
        };
        // Lowercasing can change a path's length, so the separators find where the directory ends in the original.
        let separators = prefix.matches('/').count();
        self.files.iter().filter(move |(key, _)| key.starts_with(&prefix)).map(
            move |(_, (path, _))| {
                let (separator, _) = path.match_indices('/').nth(separators - 1).unwrap();
                &path[separator + 1..]
            },
        )
    }

    fn same_name(&self, a: &str, b: &str) -> bool {
        a == b || !self.use_case_sensitive_file_names && self.canonical(a) == self.canonical(b)
    }
}

pub fn run(
    payload: &Payload,
    options: Options,
    cwd: &str,
    writer: &mut dyn Write,
) -> Result<(), String> {
    run_incremental(payload, options, cwd, None, writer)
}

/// `run`, reusing the results of the last run (`incremental`) when there are settings for it.
pub fn run_incremental(
    payload: &Payload,
    options: Options,
    cwd: &str,
    incremental: Option<incremental::Settings>,
    writer: &mut dyn Write,
) -> Result<(), String> {
    run_with_mode(payload, options, cwd, incremental, writer, false)
}

/// Runs one headless CLI request whose process exits immediately afterwards, so the final program can skip
/// checker-region bookkeeping and program teardown as `tsrs` does.
pub(crate) fn run_one_shot(
    payload: &Payload,
    options: Options,
    cwd: &str,
    incremental: Option<incremental::Settings>,
    writer: &mut dyn Write,
) -> Result<(), String> {
    run_with_mode(payload, options, cwd, incremental, writer, true)
}

fn run_with_mode(
    payload: &Payload,
    options: Options,
    cwd: &str,
    incremental: Option<incremental::Settings>,
    writer: &mut dyn Write,
    one_shot: bool,
) -> Result<(), String> {
    let scan_clock = tsrs_incremental::SnapshotClock::now();
    let overrides = Arc::new(SourceOverrides::new(
        &payload.source_overrides,
        osvfs::fs().use_case_sensitive_file_names(),
    ));
    let read_overrides = Arc::clone(&overrides);
    let directory_overrides = Arc::clone(&overrides);
    let entries_overrides = Arc::clone(&overrides);
    let stat_overrides = Arc::clone(&overrides);
    let realpath_overrides = Arc::clone(&overrides);
    let read_cache = tsrs_core::collections::SyncMap::<String, Option<String>>::default();
    let fs = wrapvfs::wrap(
        osvfs::fs(),
        wrapvfs::Replacements {
            file_exists: Some(Box::new(move |path| {
                overrides.get(path).is_some() || osvfs::fs().file_exists(path)
            })),
            read_file: Some(Box::new(move |path| {
                if let Some(source) = read_overrides.get(path) {
                    return Some(source.to_owned());
                }
                // Source files are cached parsed and bound in `Shared::files`; keep raw reads only for configs/JSON.
                if !tspath::file_extension_is(path, tspath::EXTENSION_JSON) {
                    return osvfs::fs().read_file(path);
                }
                if let Some(source) = read_cache.load(path) {
                    return source;
                }
                let source = osvfs::fs().read_file(path);
                read_cache.store(path.to_owned(), source.clone());
                source
            })),
            directory_exists: Some(Box::new(move |path| {
                directory_overrides.below(path).next().is_some()
                    || osvfs::fs().directory_exists(path)
            })),
            get_accessible_entries: Some(Box::new(move |path| {
                let mut entries = osvfs::fs().get_accessible_entries(path);
                let mut added = false;
                for relative in entries_overrides.below(path) {
                    let (names, name) = match relative.split_once('/') {
                        Some((directory, _)) => (&mut entries.directories, directory),
                        None => (&mut entries.files, relative),
                    };
                    // An entry on disk keeps its spelling.
                    if !names.iter().any(|existing| entries_overrides.same_name(existing, name)) {
                        names.push(name.into());
                        added = true;
                    }
                }
                if added {
                    entries.files.sort_unstable();
                    entries.directories.sort_unstable();
                }
                entries
            })),
            stat: Some(Box::new(move |path| {
                stat_overrides.get(path).map_or_else(
                    || osvfs::fs().stat(path),
                    |source| {
                        Some(tsrs_vfs::FileInfo {
                            name: path.into(),
                            size: i64::try_from(source.len()).unwrap(),
                            mode: tsrs_vfs::FileMode::None,
                            mod_time: None,
                        })
                    },
                )
            })),
            realpath: Some(Box::new(move |path| {
                if realpath_overrides.get(path).is_some() {
                    path.into()
                } else {
                    osvfs::fs().realpath(path)
                }
            })),
            ..Default::default()
        },
    );
    let base_fs: Arc<dyn FS> = Arc::new(fs);
    let recording_fs = (incremental.is_some() && payload.source_overrides.is_empty())
        .then(|| Arc::new(tsrs_incremental::StatRecordingFS::new(Arc::clone(&base_fs), &[])));
    let cached_inner: Arc<dyn FS> = match &recording_fs {
        Some(rec) => Arc::clone(rec) as Arc<dyn FS>,
        None => base_fs,
    };
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(cachedvfs::from(cached_inner)));
    let host = ConfigHost {
        existing_options: options
            .run_external_code
            .then(|| CompilerOptions { run_external_code: Tristate::True, ..Default::default() }),
        incremental,
        scan_clock,
        recording_fs,
        ..ConfigHost::new(Arc::clone(&fs), cwd.into())
    };
    let region = tsrs_core::arena::Region::new_scratch(1 << 20);
    run_in_region(payload, options, cwd, writer, &fs, &host, &region, one_shot)
}

struct VerifiedReuseGuard<'a>(&'a tsrs_incremental::StatRecordingFS<Arc<dyn FS>>);

impl Drop for VerifiedReuseGuard<'_> {
    fn drop(&mut self) {
        self.0.set_verified_reuse(None);
    }
}

struct ProgramOwner {
    program: &'static Program,
    free_on_drop: bool,
    // Dropped after the program is freed.
    _content_mappers: Option<ContentMappers>,
}

impl Drop for ProgramOwner {
    fn drop(&mut self) {
        if !self.free_on_drop {
            return;
        }
        // SAFETY: each program is created once here, is never shared with another version, and all checker handles have been dropped.
        unsafe {
            tsrs_compiler::free_unshared_program(self.program);
        }
    }
}

// A program's content mapper project and host, closed in that order as the CLI's `ContentMapperCloser` does: a host
// that is still open keeps its mapper processes running.
struct ContentMappers {
    host: Arc<dyn contentmapper::Host>,
    project: Arc<dyn contentmapper::Project>,
}

impl ContentMappers {
    // The CLI's `new_content_mapper_host`, and the language server's project for a program that loads referenced
    // projects' sources: one for the root and every config it references that declares content mappers, as a
    // referenced project's files are mapped by its own mappers. No host is kept when none of them declares one.
    fn open(
        config: P<ParsedCommandLine>,
        get_reference: impl Fn(&str) -> Option<P<ParsedCommandLine>>,
    ) -> Option<Self> {
        let options = config.compiler_options()?;
        if !options.run_external_code.is_true() {
            return None;
        }
        let host = contentmapper::new_host_with_options(
            &tsrs_core::context::Context::background(),
            Arc::new(contentmapper::ProcessSpawner),
            Locale(options.locale.clone()),
            contentmapper::HostOptions::default(),
        );
        let Some(project) =
            tsrs_compiler::new_content_mapper_projects(&*host, config, get_reference)
        else {
            let _ = host.close();
            return None;
        };
        Some(Self { host, project })
    }
}

impl Drop for ContentMappers {
    fn drop(&mut self) {
        let _ = self.project.close();
        let _ = self.host.close();
    }
}

fn run_in_region(
    payload: &Payload,
    options: Options,
    cwd: &str,
    writer: &mut dyn Write,
    fs: &Arc<dyn FS>,
    host: &ConfigHost,
    request_region: &tsrs_core::arena::Region,
    one_shot: bool,
) -> Result<(), String> {
    let mut file_configs = BTreeMap::new();
    let mut timings: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for config in &payload.configs {
        for path in &config.file_paths {
            file_configs.insert(tspath::normalize_slashes(path), config.rules.as_slice());
        }
    }
    let mut checked_rule_sets: FxHashSet<(*const ConfiguredRule, usize)> = FxHashSet::default();
    for rules in file_configs.values() {
        if checked_rule_sets.insert((rules.as_ptr(), rules.len())) {
            for rule in *rules {
                crate::registry::require_implemented(&rule.name)?;
            }
        }
    }
    let (programs, mut unmatched, mut config_cache) =
        discover_programs(&file_configs, cwd, host, request_region);
    let shared = Arc::clone(&host.shared);
    let programs: Vec<(String, Vec<(String, bool)>)> = programs.into_iter().collect();
    let mut program_root_counts: Vec<usize> = Vec::with_capacity(programs.len());
    let configs: Vec<Mutex<Option<ParsedCommandLine>>> = programs
        .iter()
        .map(|(config_path, files)| {
            let key =
                tspath::to_path(config_path, &host.cwd, host.fs.use_case_sensitive_file_names());
            let config = config_cache.remove(&key).flatten().filter(|config| {
                config.config_name() == tspath::get_normalized_absolute_path(config_path, &host.cwd)
            });
            program_root_counts.push(config.as_ref().map_or(files.len(), |c| c.file_names().len()));
            Mutex::new(config)
        })
        .collect();
    drop(config_cache);
    // A one-shot CLI process exits right after writing its output, so its strictly final program can skip checker
    // regions and program teardown as `tsrs` does without ever holding two programs in memory at once. When there is
    // one tsconfig program with no non-root candidates that could fall back to `unmatched`, run and free any unmatched
    // inferred program first (buffering its frames so output order stays identical) and leave the tsconfig program last.
    let has_candidates =
        programs.iter().any(|(_, files)| files.iter().any(|(_, candidate)| *candidate));
    let final_single_program = one_shot && programs.len() == 1 && !has_candidates;
    let free_programs = !final_single_program;
    let pre_unmatched = if final_single_program && !unmatched.is_empty() {
        let pre_files = std::mem::take(&mut unmatched);
        let mut out = Vec::new();
        let mut pre_timings = BTreeMap::new();
        let result = lint_unmatched(
            &pre_files,
            payload,
            options,
            cwd,
            fs,
            &shared,
            &file_configs,
            request_region,
            true,
            true,
            &mut out,
            &mut pre_timings,
        );
        Some((result, out, pre_timings))
    } else {
        None
    };
    let (workers, order, per_program) =
        schedule_programs(&programs, &program_root_counts, host.incremental.is_some());
    let next = AtomicUsize::new(0);
    let linted: Vec<Mutex<Option<Linted>>> = programs.iter().map(|_| Mutex::new(None)).collect();
    // What a worker allocates outside its programs' loader regions, such as a tsconfig whose discovery parse it
    // cannot reuse, goes to a scratch region of its own, kept until the request ends as the calling thread's is.
    let scratch = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for i in 0..workers.min(programs.len()) {
            std::thread::Builder::new()
                .name(format!("lint-program-{i}"))
                .stack_size(512 << 20)
                .spawn_scoped(scope, || {
                    let region = tsrs_core::arena::Region::new_scratch(1 << 20);
                    let entered = region.enter();
                    loop {
                        // Only hands out distinct indices. Results reach the caller through the `linted` mutexes
                        // and the scope's join.
                        let slot = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&index) = order.get(slot) else {
                            break;
                        };
                        let (config_path, files) = &programs[index];
                        let mut output = Vec::new();
                        let mut program_timings = BTreeMap::new();
                        let mut dropped = Vec::new();
                        let result = lint_program(
                            config_path,
                            configs[index].lock().unwrap().take(),
                            files,
                            payload,
                            options,
                            host.incremental.as_ref(),
                            per_program[index],
                            free_programs,
                            &mut output,
                            fs,
                            host,
                            &shared,
                            &file_configs,
                            &mut program_timings,
                            &mut dropped,
                        );
                        *linted[index].lock().unwrap() =
                            Some((result, output, program_timings, dropped));
                    }
                    drop(entered);
                    scratch.lock().unwrap().push(region);
                })
                .expect("failed to spawn a lint thread");
        }
    });
    // Output in program order, as when the programs ran one after another.
    let mut had_dropped = false;
    for slot in linted {
        let (result, output, program_timings, dropped) = slot.into_inner().unwrap().unwrap();
        writer.write_all(&output).map_err(|error| error.to_string())?;
        merge_timings(&mut timings, program_timings);
        if !dropped.is_empty() {
            had_dropped = true;
            unmatched.extend(dropped);
        }
        result?;
    }
    if had_dropped {
        unmatched.sort();
    }
    if let Some((result, output, pre_timings)) = pre_unmatched {
        writer.write_all(&output).map_err(|error| error.to_string())?;
        merge_timings(&mut timings, pre_timings);
        result?;
    } else if !unmatched.is_empty() {
        lint_unmatched(
            &unmatched,
            payload,
            options,
            cwd,
            fs,
            &shared,
            &file_configs,
            request_region,
            !one_shot,
            false,
            writer,
            &mut timings,
        )?;
    }
    if options.debug_timings {
        let mut records = timings.into_iter().collect::<Vec<_>>();
        records.sort_by(|(left_name, (left_duration, _)), (right_name, (right_duration, _))| {
            right_duration.cmp(left_duration).then_with(|| left_name.cmp(right_name))
        });
        protocol::write_message(
            writer,
            MessageType::Timing,
            &protocol::object([(
                "rules",
                Value::Array(
                    records
                        .into_iter()
                        .map(|(name, (duration, calls))| {
                            protocol::object([
                                ("rule_name", Value::String(name)),
                                ("duration", Value::Number(duration as f64)),
                                ("calls", Value::Number(calls as f64)),
                            ])
                        })
                        .collect(),
                ),
            )]),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A program's result, output, rule timings, and any non-root candidates absent from the program.
type Linted = (Result<(), String>, Vec<u8>, BTreeMap<String, (u64, u64)>, Vec<String>);

const SHARED_POOL_MIN_PARALLEL_ROUND: usize = 128;
const LARGE_PROGRAM_PARALLEL_LOAD_MIN: usize = 1024;
const MAX_PROGRAM_THREADS: usize = 32;

#[derive(Clone, Copy)]
struct ProgramConcurrency {
    checkers: Option<i64>,
    /// Set in multi-program requests, where a small program held to one checker also loads and binds on one thread.
    multi_program: bool,
    /// In `--incremental` multi-program requests, large programs (>= `LARGE_PROGRAM_PARALLEL_LOAD_MIN` roots)
    /// scheduled with one checker still load and bind in parallel.
    allow_parallel_load: bool,
    min_parallel_round_files: usize,
}

impl ProgramConcurrency {
    /// The checker count and `single_threaded` a program runs with, given its tsconfig's `checkers`. That option caps
    /// the scheduled count rather than being replaced by it: tsgo sizes the checker pool from it (checkerpool.go:328
    /// newCheckerPoolWithAssignment), and lowering it is how a project bounds the memory a lint run takes.
    fn resolve(self, configured: Option<i64>) -> (Option<i64>, Tristate) {
        let checkers = match (self.checkers, configured) {
            (Some(scheduled), Some(configured)) => Some(scheduled.min(configured)),
            (scheduled, _) => scheduled,
        };
        let single_threaded = if self.multi_program
            && !self.allow_parallel_load
            && checkers.is_some_and(|n| n <= 1)
        {
            Tristate::True
        } else {
            Tristate::Unknown
        };
        (checkers, single_threaded)
    }
}

/// Splits the process thread budget (`RAYON_NUM_THREADS`, or available cores) between concurrent programs and
/// per-program checkers, which a tsconfig's own `checkers` caps (`ProgramConcurrency::resolve`). Single-program
/// requests keep the compiler's own defaults; multi-program requests run largest-first so heavy programs start early
/// without oversubscribing the machine or serializing on `RAYON_NUM_THREADS`.
fn schedule_programs(
    programs: &[(String, Vec<(String, bool)>)],
    program_root_counts: &[usize],
    incremental: bool,
) -> (usize, Vec<usize>, Vec<ProgramConcurrency>) {
    let explicit = rayon_num_threads();
    if programs.len() <= 1 {
        let concurrency = ProgramConcurrency {
            checkers: explicit.map(|n| n as i64),
            multi_program: false,
            allow_parallel_load: false,
            min_parallel_round_files: 2,
        };
        return (1, (0..programs.len()).collect(), vec![concurrency; programs.len()]);
    }
    let budget = thread_budget();
    let workers = budget.min(programs.len()).clamp(1, MAX_PROGRAM_THREADS);
    let base_checkers = (budget / workers).max(1);
    let total_files: usize = programs.iter().map(|(_, files)| files.len()).sum();
    let shared_pool_contended = workers >= 4;

    let mut order: Vec<usize> = (0..programs.len()).collect();
    order.sort_by(|&a, &b| programs[b].1.len().cmp(&programs[a].1.len()).then_with(|| a.cmp(&b)));

    let per_program = programs
        .iter()
        .enumerate()
        .map(|(i, (_, files))| {
            if budget <= 1 {
                return ProgramConcurrency {
                    checkers: Some(1),
                    multi_program: true,
                    allow_parallel_load: false,
                    min_parallel_round_files: 2,
                };
            }
            let file_count = files.len().max(1);
            let share = (budget * file_count) / total_files.max(1);
            let checkers = if file_count >= SHARED_POOL_MIN_PARALLEL_ROUND && share >= 2 {
                share.max(base_checkers).min(budget)
            } else {
                base_checkers.min(file_count)
            };
            ProgramConcurrency {
                checkers: Some(checkers as i64),
                multi_program: true,
                allow_parallel_load: incremental
                    && checkers == 1
                    && program_root_counts[i] >= LARGE_PROGRAM_PARALLEL_LOAD_MIN,
                min_parallel_round_files: if shared_pool_contended {
                    SHARED_POOL_MIN_PARALLEL_ROUND
                } else {
                    2
                },
            }
        })
        .collect();
    (workers, order, per_program)
}

// As in tsgolint (patches/0003), a config with a syntax error counts as `{}` with that error: linting its files with
// default options would report, and fix, code that is fine under the real ones.
fn parse_config(
    config_path: &str,
    options: Option<&CompilerOptions>,
    host: &dyn ParseConfigHost,
    shared: &Shared,
) -> (Option<ParsedCommandLine>, Vec<P<TsDiagnostic>>) {
    let cwd = host.get_current_directory();
    let name = tspath::get_normalized_absolute_path(config_path, cwd);
    let path = tspath::to_path(&name, cwd, host.fs().use_case_sensitive_file_names());
    let Some(text) = host.fs().read_file(&name) else {
        // Reports the read error.
        return tsrs_tsoptions::get_parsed_command_line_of_config_file_path(
            &name,
            path,
            options,
            None,
            host,
            Some(shared),
        );
    };
    let parse = |text: &str| {
        tsrs_tsoptions::new_tsconfig_source_file_from_file_path(&name, path.clone(), text)
    };
    let mut file = parse(&text);
    let error = file.source_file.diagnostics().first().copied();
    if error.is_some() {
        file = parse("{}");
    }
    let mut config = tsrs_tsoptions::parse_json_source_file_config_file_content(
        file,
        host,
        &tspath::get_directory_path(&name),
        options,
        None,
        &name,
        &[],
        Some(shared),
    );
    if let Some(error) = error {
        config.errors = vec![error];
    }
    (Some(config), Vec::new())
}

/// Lints one tsconfig program into `writer`: its config errors, or its files.
fn lint_program(
    config_path: &str,
    discovered: Option<ParsedCommandLine>,
    files: &[(String, bool)],
    payload: &Payload,
    options: Options,
    incremental: Option<&incremental::Settings>,
    concurrency: ProgramConcurrency,
    free_program: bool,
    writer: &mut dyn Write,
    fs: &Arc<dyn FS>,
    host: &ConfigHost,
    shared: &Arc<Shared>,
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
    timings: &mut BTreeMap<String, (u64, u64)>,
    unmatched: &mut Vec<String>,
) -> Result<(), String> {
    // Dropped after the program: nothing that outlives a program points into its loader regions.
    let regions = free_program.then(RequestRegions::default);
    let (config, diagnostics) = discovered.map_or_else(
        || parse_config(config_path, host.existing_options.as_ref(), host, &host.shared),
        |config| (Some(config), Vec::new()),
    );
    let has_direct_files = files.iter().any(|(_, candidate)| !candidate);
    let push_candidates = |unmatched: &mut Vec<String>| {
        for (name, candidate) in files {
            if *candidate {
                unmatched.push(name.clone());
            }
        }
    };
    if !diagnostics.is_empty() {
        push_candidates(unmatched);
        if has_direct_files {
            for diagnostic in diagnostics {
                report_config_error(diagnostic, config_path, false, writer)?;
            }
        }
        return Ok(());
    }
    let mut config = config.ok_or_else(|| format!("couldn't read tsconfig at {config_path}"))?;
    if !config.errors.is_empty() && !options.suppress_program_diagnostics {
        push_candidates(unmatched);
        if has_direct_files {
            for diagnostic in &config.errors {
                report_config_error(*diagnostic, config_path, false, writer)?;
            }
        }
        return Ok(());
    }
    let mut session = incremental.and_then(|settings| {
        incremental::Session::open(
            settings,
            &mut config,
            payload,
            options,
            &host.cwd,
            files.len(),
            host.scan_clock,
            host.recording_fs.as_deref(),
        )
    });
    let mut reuse_guard: Option<VerifiedReuseGuard<'_>> = None;
    if let Some(mut sess) = session.take() {
        let (_, single_threaded) = concurrency.resolve(config.compiler_options().unwrap().checkers);
        let is_single_threaded = single_threaded
            .default_if_unknown(config.compiler_options().unwrap().single_threaded)
            .is_true();
        match sess.try_stat_fast_path(
            &config,
            files,
            &**fs,
            &bundled::default_lib_path(),
            is_single_threaded,
            file_configs,
            writer,
            unmatched,
        )? {
            incremental::StatFastPath::Done => return Ok(()),
            incremental::StatFastPath::Fallback(reuse) => {
                if let (Some(rec), Some(reuse)) = (host.recording_fs.as_deref(), reuse) {
                    rec.set_verified_reuse(Some(reuse));
                    reuse_guard = Some(VerifiedReuseGuard(rec));
                }
                session = Some(sess);
            }
        }
    }
    let (checkers, _) = concurrency.resolve(config.compiler_options().unwrap().checkers);
    if let Some(checkers) = checkers {
        config.parsed_config.compiler_options = Some(P::new(CompilerOptions {
            checkers: Some(checkers),
            ..(*config.compiler_options().unwrap()).clone()
        }));
    }
    let config_p = P::new(config);
    config_p.file_names_by_path();
    let res = lint_program_with_config(
        config_path,
        config_p,
        files,
        payload,
        options,
        session,
        incremental,
        concurrency,
        free_program,
        writer,
        fs,
        host,
        shared,
        file_configs,
        timings,
        unmatched,
        regions,
    );
    drop(reuse_guard);
    res
}

fn lint_program_with_config(
    config_path: &str,
    config: P<ParsedCommandLine>,
    files: &[(String, bool)],
    payload: &Payload,
    options: Options,
    session: Option<incremental::Session>,
    incremental: Option<&incremental::Settings>,
    concurrency: ProgramConcurrency,
    free_program: bool,
    writer: &mut dyn Write,
    fs: &Arc<dyn FS>,
    host: &ConfigHost,
    shared: &Arc<Shared>,
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
    timings: &mut BTreeMap<String, (u64, u64)>,
    unmatched: &mut Vec<String>,
    regions: Option<RequestRegions>,
) -> Result<(), String> {
    let root_file_count = config.file_names().len();
    let program = create_program_from_p(
        config,
        Arc::clone(fs),
        &tspath::get_directory_path(config_path),
        &host.cwd,
        true,
        concurrency,
        // The signatures that an incremental run stores are computed from the trees, after the files are linted.
        // In `--incremental` mode, leaf regions also only free files that `run_program` lints, so creating per-file
        // regions when a sparse program skips caching and lints fewer than 1/16 of its roots wastes VM mappings
        // without freeing them early.
        if session.is_some()
            || (incremental.is_some() && files.len().saturating_mul(16) < root_file_count)
        {
            tsrs_compiler::LeafMode::Off
        } else {
            tsrs_compiler::fileregions::enabled_mode()
        },
        regions.as_ref().map(|r| Arc::clone(&r.loaders)),
        shared,
        false,
    );
    let program_ref = program.program;
    // A mapper's reports depend on more than the program's files. The mappers can be those of a referenced project.
    let session = session.filter(|_| program_ref.host().content_mapper_project().is_none());
    let mut program_files = Vec::with_capacity(files.len());
    let unmatched_before = unmatched.len();
    for (name, candidate) in files {
        if *candidate && program_ref.get_source_file(name).is_none() {
            unmatched.push(name.clone());
        } else {
            program_files.push(name.clone());
        }
    }
    if program_files.is_empty() {
        return Ok(());
    }
    let diagnostics = without_run_external_code_error(
        program_ref.get_program_diagnostics(),
        options.run_external_code,
    );
    if !diagnostics.is_empty() && !options.suppress_program_diagnostics {
        for diagnostic in diagnostics {
            report_config_error(diagnostic, config_path, true, writer)?;
        }
        return Ok(());
    }
    let Some(session) = session else {
        return run_program(
            program_ref,
            &program_files,
            payload,
            options,
            writer,
            file_configs,
            timings,
        );
    };
    let mut run_timings = BTreeMap::new();
    let outcome = session.lint(
        program_ref,
        &program_files,
        file_configs,
        host.recording_fs.as_deref(),
        writer,
        &mut |files, writer| {
            let timings = &mut run_timings;
            run_program(program_ref, files, payload, options, writer, file_configs, timings)
        },
    )?;
    if outcome == incremental::Outcome::Done {
        merge_timings(timings, run_timings);
        return Ok(());
    }
    drop(program);
    drop(regions);
    unmatched.truncate(unmatched_before);
    lint_program(
        config_path,
        None,
        files,
        payload,
        options,
        None,
        concurrency,
        free_program,
        writer,
        fs,
        host,
        shared,
        file_configs,
        timings,
        unmatched,
    )
}

fn lint_unmatched(
    unmatched: &[String],
    payload: &Payload,
    options: Options,
    cwd: &str,
    fs: &Arc<dyn FS>,
    shared: &Arc<Shared>,
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
    request_region: &tsrs_core::arena::Region,
    free_program: bool,
    keep_non_root_ts_local: bool,
    writer: &mut dyn Write,
    timings: &mut BTreeMap<String, (u64, u64)>,
) -> Result<(), String> {
    let _scope = request_region.enter();
    let regions = free_program.then(RequestRegions::default);
    let config = tsrs_tsoptions::new_parsed_command_line(
        P::new(CompilerOptions {
            allow_js: Tristate::True,
            module: ModuleKind::ES_NEXT,
            module_resolution: ModuleResolutionKind::BUNDLER,
            target: ScriptTarget::ES2022,
            jsx: JsxEmit::REACT_JSX,
            allow_importing_ts_extensions: Tristate::True,
            strict_null_checks: Tristate::True,
            strict_function_types: Tristate::True,
            source_map: Tristate::True,
            es_module_interop: Tristate::True,
            allow_non_ts_extensions: Tristate::True,
            resolve_json_module: Tristate::True,
            ..Default::default()
        }),
        unmatched.to_vec(),
        Vec::new(),
        tspath::ComparePathsOptions {
            current_directory: cwd.into(),
            use_case_sensitive_file_names: fs.use_case_sensitive_file_names(),
        },
    );
    let unmatched_concurrency = ProgramConcurrency {
        checkers: rayon_num_threads().map(|n| n as i64),
        multi_program: false,
        allow_parallel_load: false,
        min_parallel_round_files: 2,
    };
    let program = create_program(
        config,
        Arc::clone(fs),
        cwd,
        cwd,
        false,
        unmatched_concurrency,
        tsrs_compiler::fileregions::enabled_mode(),
        regions.as_ref().map(|r| Arc::clone(&r.loaders)),
        shared,
        keep_non_root_ts_local,
    );
    run_program(program.program, unmatched, payload, options, writer, file_configs, timings)
}

fn create_program(
    mut config: ParsedCommandLine,
    fs: Arc<dyn FS>,
    cwd: &str,
    request_cwd: &str,
    references: bool,
    concurrency: ProgramConcurrency,
    leaf_files: tsrs_compiler::LeafMode,
    loader_regions: Option<Arc<tsrs_compiler::ProgramRegions>>,
    shared: &Arc<Shared>,
    keep_non_root_ts_local: bool,
) -> ProgramOwner {
    let (checkers, _) = concurrency.resolve(config.compiler_options().unwrap().checkers);
    if let Some(checkers) = checkers {
        config.parsed_config.compiler_options = Some(P::new(CompilerOptions {
            checkers: Some(checkers),
            ..(*config.compiler_options().unwrap()).clone()
        }));
    }
    let config = P::new(config);
    // Built here, not lazily inside a shared file's region.
    config.file_names_by_path();
    create_program_from_p(
        config,
        fs,
        cwd,
        request_cwd,
        references,
        concurrency,
        leaf_files,
        loader_regions,
        shared,
        keep_non_root_ts_local,
    )
}

fn create_program_from_p(
    config: P<ParsedCommandLine>,
    fs: Arc<dyn FS>,
    cwd: &str,
    request_cwd: &str,
    references: bool,
    concurrency: ProgramConcurrency,
    leaf_files: tsrs_compiler::LeafMode,
    loader_regions: Option<Arc<tsrs_compiler::ProgramRegions>>,
    shared: &Arc<Shared>,
    keep_non_root_ts_local: bool,
) -> ProgramOwner {
    let (_, single_threaded) = concurrency.resolve(config.compiler_options().unwrap().checkers);
    let package_json_cache = shared.package_json_cache(request_cwd, &*fs);
    // As in the CLI, `TSRS_LIB_PATH` overrides where the default libraries are read from.
    let host = tsrs_compiler::new_compiler_host(
        cwd,
        fs,
        &bundled::default_lib_path(),
        Some(Arc::clone(shared) as Arc<dyn ExtendedConfigCache + Send>),
        None,
        None,
    );
    let mut host = Host {
        host,
        shared: Arc::clone(shared),
        config,
        content_mapper_project: None,
        keep_non_root_ts_local,
    };
    // Through the program's own host: its referenced command lines are the ones whose mappers the program looks up.
    let content_mappers = ContentMappers::open(config, |name| {
        let path = tspath::to_path(
            name,
            host.get_current_directory(),
            host.fs().use_case_sensitive_file_names(),
        );
        host.get_resolved_project_reference(name, path)
    });
    host.content_mapper_project =
        content_mappers.as_ref().map(|mappers| Arc::clone(&mappers.project));
    let host = Arc::new(host);
    let free_on_drop = loader_regions.is_some();
    let mut options = ProgramOptions::new(config, host);
    options.single_threaded = single_threaded;
    options.min_parallel_round_files = concurrency.min_parallel_round_files;
    options.use_source_of_project_reference = references;
    options.regions = loader_regions;
    options.borrow_import_names = !free_on_drop;
    options.suggestions = false;
    options.leaf_files = leaf_files;
    // The checkers' memory goes back with the program (`free_unshared_program`), before the next program's is built.
    options.checker_regions = free_on_drop;
    options.parallel_pool_drop = true;
    // A content mapper changes the files a resolution sees, so its program keeps its resolutions to itself.
    let shared_resolutions = (share_module_resolution() && content_mappers.is_none()).then(|| {
        let mut project_references: Vec<&str> =
            config.resolved_project_reference_paths().iter().map(String::as_str).collect();
        project_references.sort_unstable();
        // Whether referenced projects' sources stand in for their outputs decides the resolution host.
        let sources_for_references = references
            && !config
                .compiler_options()
                .unwrap()
                .disable_source_of_project_reference_redirect
                .is_true();
        format!("{sources_for_references} {project_references:?}")
    });
    // Project references and content mappers can change which files the resolver sees.
    let reuse_types = config.project_references().is_empty()
        && config.content_mappers().is_empty()
        && config.compiler_options().unwrap().types.is_some();
    let shared = Arc::clone(shared);
    options.create_module_resolver = Some(Arc::new(move |mut resolver_options| {
        resolver_options.package_json_cache = Some(package_json_cache);
        if let Some(references) = &shared_resolutions {
            resolver_options.shared_module_resolution_cache =
                Some(shared.module_resolution_cache(&resolver_options, references));
        }
        let mut resolver = tsrs_module::new_resolver(resolver_options);
        if reuse_types
            && let Some(directives) =
                shared.type_directives.lock().unwrap().remove(config.config_name())
        {
            resolver.type_ref_directive_resolution_cache = directives.resolutions;
        }
        Box::new(resolver)
    }));
    let program = tsrs_compiler::new_program(&Context::default(), options)
        .expect("a program without cancellation is always created");
    ProgramOwner { program, free_on_drop, _content_mappers: content_mappers }
}

/// The threads a request may run at once: `RAYON_NUM_THREADS`, or the available cores.
pub(crate) fn thread_budget() -> usize {
    rayon_num_threads().unwrap_or_else(tsrs_core::cores::available)
}

/// `RAYON_NUM_THREADS` (oxlint's thread count), when set to a positive integer.
fn rayon_num_threads() -> Option<usize> {
    std::env::var("RAYON_NUM_THREADS").ok().and_then(|value| value.parse().ok()).filter(|&n| n > 0)
}

// Lints the files on the program's checker pool: one thread per checker, starting from its locality-assigned files
// and stealing remaining work under the fast preset so every checker stays busy while keeping stolen files on the
// checker that already built their types. Output keeps the order of `files`.
fn run_program(
    program: &'static Program,
    files: &[String],
    payload: &Payload,
    options: Options,
    writer: &mut dyn Write,
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
    timings: &mut BTreeMap<String, (u64, u64)>,
) -> Result<(), String> {
    program.bind_source_files();
    let mut work = Vec::with_capacity(files.len());
    for name in files {
        let Some(file) = program.get_source_file(name) else {
            // A file in a foreign format that no content mapper of this program transforms: nothing to lint.
            if !has_script_extension(name) {
                continue;
            }
            return Err(format!("Expected file '{name}' to be in program"));
        };
        let configured = file_configs.get(name).copied().unwrap_or_default();
        if payload.report_syntactic || payload.report_semantic || !configured.is_empty() {
            work.push((file, configured));
            // The other outputs of a content-mapped file (such as each `<script>` of an Astro component) are checked and
            // linted with the same rules, and reported on the original file.
            for &supplemental in file.supplemental_source_files() {
                work.push((supplemental, configured));
            }
        }
    }
    if work.is_empty() {
        return Ok(());
    }
    let lint_files: Vec<P<SourceFile>> = work.iter().map(|&(file, _)| file).collect();
    let has_rules = work.iter().any(|&(_, configured)| !configured.is_empty());
    let has_checked_files = payload.report_semantic
        && lint_files.iter().any(|&file| !program.skip_type_checking(file, false));
    let declarations = payload.report_semantic && program.options().get_emit_declarations();
    // Prepare the checker pool ahead of `classify` so `fileregions::prepare` overlaps with checker creation and
    // file assignment, as `tsrs --noEmit` does.
    if !declarations && tsrs_compiler::fileregions::enabled_mode() != tsrs_compiler::LeafMode::Off {
        program.prepare_checker_pool();
    }
    // As the CLI's `--noEmit` check does, a leaf file's tree and binder output go back to the system once nothing
    // reads them any more (fileregions.rs): here after the file's rules, the last pass over it. No other file refers
    // to a leaf, so no other file's check or rule reaches it, and the checkers' whole-program scans pass over it. The
    // declaration pass reads every tree, so a request that runs it keeps them all.
    let free_leaves = !declarations && tsrs_compiler::fileregions::classify(program);
    // A file listed under two names is visited twice, so it is kept.
    let mut visits: FxHashMap<P<SourceFile>, u32> = FxHashMap::default();
    if free_leaves {
        for &file in &lint_files {
            *visits.entry(file).or_default() += 1;
        }
    }
    let collected_outputs: Mutex<Vec<(usize, u8, Vec<u8>)>> = Mutex::new(Vec::new());
    let collected_mapped: Mutex<Vec<(usize, Vec<Diagnostic>)>> = Mutex::new(Vec::new());
    let collected_globals: Mutex<Vec<P<TsDiagnostic>>> = Mutex::new(Vec::new());
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let pool_timings: Mutex<BTreeMap<String, (u64, u64)>> = Mutex::new(BTreeMap::new());
    let can_free_leaf =
        |file: P<SourceFile>| free_leaves && file.is_check_leaf() && visits.get(&file) == Some(&1);
    let run_lint_list = |checker: &mut tsrs_checker::Checker,
                         visited: &[(usize, P<SourceFile>)]| {
        let mut local_outputs: Vec<(usize, u8, Vec<u8>)> = Vec::new();
        let mut local_mapped: Vec<(usize, Vec<Diagnostic>)> = Vec::new();
        let mut local_timings = BTreeMap::new();
        let mut output = Vec::new();
        for &(index, file) in visited {
            let configured = work[index].1;
            if configured.is_empty() {
                continue;
            }
            let leaf = file.is_check_leaf();
            output.clear();
            let mut mapped = Vec::new();
            // This checker reads the leaf until its rules are done, as the one that checks it does.
            checker.set_readable_leaf(leaf.then_some(file));
            let linted = lint_one(
                program,
                file,
                configured,
                options,
                checker,
                &mut output,
                &mut mapped,
                &mut local_timings,
            );
            checker.set_readable_leaf(None);
            if let Err(error) = linted {
                errors.lock().unwrap().push(error);
            }
            if !output.is_empty() {
                local_outputs.push((index, 1, std::mem::take(&mut output)));
            }
            if !mapped.is_empty() {
                local_mapped.push((index, mapped));
            }
            if can_free_leaf(file) {
                tsrs_compiler::fileregions::free(program, file);
            }
        }
        if !local_outputs.is_empty() {
            collected_outputs.lock().unwrap().extend(local_outputs);
        }
        if !local_mapped.is_empty() {
            collected_mapped.lock().unwrap().extend(local_mapped);
        }
        if options.debug_timings && !local_timings.is_empty() {
            merge_timings(&mut pool_timings.lock().unwrap(), local_timings);
        }
    };
    let context = Context::default();
    if !has_checked_files && !declarations {
        // Single-pass mode (lint-only, syntactic-only, or `noCheck`/all-JS where no file is type-checked): collect
        // global diagnostics before any rule runs so a rule's type query cannot surface a bogus global error on the
        // tsconfig, then run syntactic/include-processor diagnostics and rules in one pass and free leaves
        // immediately.
        if payload.report_semantic {
            collected_globals.lock().unwrap().extend(program.get_global_diagnostics(&context));
        }
        let pooled = program.for_each_checker_group_with_post(
            &context,
            &lint_files,
            true,
            false,
            |checker, index, file| {
                let configured = work[index].1;
                let leaf = file.is_check_leaf();
                let failed_transform = file.is_content_mapper_failure_stub();
                if payload.report_syntactic || payload.report_semantic || failed_transform {
                    let ctx = Context::default();
                    let mut check_output = Vec::new();
                    let mut unmapped_errors = Vec::new();
                    let result = (|| -> Result<(), String> {
                        if payload.report_syntactic || failed_transform {
                            for diagnostic in program.get_syntactic_diagnostics(&ctx, Some(file)) {
                                report_type_error(
                                    diagnostic,
                                    file,
                                    &mut check_output,
                                    &mut unmapped_errors,
                                )?;
                            }
                        }
                        if payload.report_semantic {
                            let diagnostics =
                                program.get_semantic_diagnostics_with_checker(&ctx, checker, file);
                            report_type_errors(
                                &diagnostics,
                                file,
                                &mut check_output,
                                &mut unmapped_errors,
                            )?;
                        }
                        report_unmapped_type_errors(file, &unmapped_errors, &mut check_output)
                    })();
                    if let Err(error) = result {
                        errors.lock().unwrap().push(error);
                    }
                    if !check_output.is_empty() {
                        collected_outputs.lock().unwrap().push((index, 0, check_output));
                    }
                }
                if !configured.is_empty() {
                    let mut output = Vec::new();
                    let mut mapped = Vec::new();
                    let mut file_timings = BTreeMap::new();
                    checker.set_readable_leaf(leaf.then_some(file));
                    let linted = lint_one(
                        program,
                        file,
                        configured,
                        options,
                        checker,
                        &mut output,
                        &mut mapped,
                        &mut file_timings,
                    );
                    checker.set_readable_leaf(None);
                    if let Err(error) = linted {
                        errors.lock().unwrap().push(error);
                    }
                    if !output.is_empty() {
                        collected_outputs.lock().unwrap().push((index, 1, output));
                    }
                    if !mapped.is_empty() {
                        collected_mapped.lock().unwrap().push((index, mapped));
                    }
                    if options.debug_timings && !file_timings.is_empty() {
                        merge_timings(&mut pool_timings.lock().unwrap(), file_timings);
                    }
                }
                if can_free_leaf(file) {
                    tsrs_compiler::fileregions::free(program, file);
                }
            },
            |_, _| {},
        );
        if !pooled {
            return Err("the program has no checker pool".into());
        }
    } else if !declarations {
        // Every file on a checker is type-checked and that checker's global diagnostics are collected before any rule
        // runs on it: a rule's type query could otherwise hit an error before type-checking does and record it without
        // a location (a global diagnostic) instead. Doing the transition per checker avoids a cross-checker barrier
        // and keeps each stolen file on the checker that already built its types.
        let pooled = program.for_each_checker_group_with_post(
            &context,
            &lint_files,
            true,
            payload.report_semantic,
            |checker, index, file| {
                let ctx = Context::default();
                let mut output = Vec::new();
                let mut unmapped_errors = Vec::new();
                let failed_transform = file.is_content_mapper_failure_stub();
                let result = (|| -> Result<(), String> {
                    if payload.report_syntactic || failed_transform {
                        for diagnostic in program.get_syntactic_diagnostics(&ctx, Some(file)) {
                            report_type_error(diagnostic, file, &mut output, &mut unmapped_errors)?;
                        }
                    }
                    if payload.report_semantic {
                        let diagnostics =
                            program.get_semantic_diagnostics_with_checker(&ctx, checker, file);
                        report_type_errors(&diagnostics, file, &mut output, &mut unmapped_errors)?;
                    }
                    report_unmapped_type_errors(file, &unmapped_errors, &mut output)
                })();
                if let Err(error) = result {
                    errors.lock().unwrap().push(error);
                }
                if !output.is_empty() {
                    collected_outputs.lock().unwrap().push((index, 0, output));
                }
                // Without lint rules on this file, free the leaf right after checking as `tsrs --noEmit` does.
                if work[index].1.is_empty() && can_free_leaf(file) {
                    tsrs_compiler::fileregions::free(program, file);
                }
            },
            |checker, visited| {
                if payload.report_semantic {
                    let globals = checker.get_global_diagnostics();
                    if !globals.is_empty() {
                        collected_globals.lock().unwrap().extend(globals);
                    }
                }
                if has_rules {
                    run_lint_list(checker, visited);
                }
            },
        );
        if !pooled {
            return Err("the program has no checker pool".into());
        }
    } else {
        // As in tsgolint, declaration diagnostics are collected once every listed file is checked. Stealing updates
        // each file's owner in pass 1 so pass 2 runs declaration diagnostics and lint rules on the same checker.
        let semantic: Vec<Mutex<Vec<P<TsDiagnostic>>>> =
            work.iter().map(|_| Mutex::new(Vec::new())).collect();
        let unmapped: Vec<Mutex<Vec<P<TsDiagnostic>>>> =
            work.iter().map(|_| Mutex::new(Vec::new())).collect();
        let pooled = program.for_each_checker_group_with_post(
            &context,
            &lint_files,
            true,
            true,
            |checker, index, file| {
                let ctx = Context::default();
                let mut output = Vec::new();
                let mut unmapped_errors = Vec::new();
                let failed_transform = file.is_content_mapper_failure_stub();
                if payload.report_syntactic || failed_transform {
                    for diagnostic in program.get_syntactic_diagnostics(&ctx, Some(file)) {
                        if let Err(error) =
                            report_type_error(diagnostic, file, &mut output, &mut unmapped_errors)
                        {
                            errors.lock().unwrap().push(error);
                        }
                    }
                }
                let diagnostics =
                    program.get_semantic_diagnostics_with_checker(&ctx, checker, file);
                *semantic[index].lock().unwrap() = diagnostics;
                *unmapped[index].lock().unwrap() = unmapped_errors;
                if !output.is_empty() {
                    collected_outputs.lock().unwrap().push((index, 0, output));
                }
            },
            |checker, _| {
                // Collect globals after pass 1 too: a checker that only ran a queued piece of a split `.d.ts` file
                // may own no files in pass 2. `sort_and_deduplicate_diagnostics` removes duplicates across passes.
                let globals = checker.get_global_diagnostics();
                if !globals.is_empty() {
                    collected_globals.lock().unwrap().extend(globals);
                }
            },
        );
        if !pooled {
            return Err("the program has no checker pool".into());
        }
        let pooled = program.for_each_checker_group_with_post(
            &context,
            &lint_files,
            false,
            false,
            |checker, index, file| {
                let mut output = Vec::new();
                let mut diagnostics = std::mem::take(&mut *semantic[index].lock().unwrap());
                diagnostics.extend(program.get_declaration_diagnostics_with_checker(
                    &Context::default(),
                    checker,
                    file,
                ));
                let mut unmapped_errors = std::mem::take(&mut *unmapped[index].lock().unwrap());
                let result =
                    report_type_errors(&diagnostics, file, &mut output, &mut unmapped_errors)
                        .and_then(|()| {
                            report_unmapped_type_errors(file, &unmapped_errors, &mut output)
                        });
                if let Err(error) = result {
                    errors.lock().unwrap().push(error);
                }
                if !output.is_empty() {
                    collected_outputs.lock().unwrap().push((index, 0, output));
                }
            },
            |checker, visited| {
                let globals = checker.get_global_diagnostics();
                if !globals.is_empty() {
                    collected_globals.lock().unwrap().extend(globals);
                }
                if has_rules {
                    run_lint_list(checker, visited);
                }
            },
        );
        if !pooled {
            return Err("the program has no checker pool".into());
        }
    }
    let mut global_output = Vec::new();
    if payload.report_semantic {
        let all_globals = collected_globals.into_inner().unwrap();
        if !all_globals.is_empty() {
            let config_file_path = &program.options().config_file_path;
            for diagnostic in tsrs_compiler::sort_and_deduplicate_diagnostics(&all_globals) {
                report_global_error(diagnostic, config_file_path, &mut global_output)?;
            }
        }
    }
    if free_leaves {
        tsrs_compiler::fileregions::pass_done();
    }
    if let Some(error) = errors.into_inner().unwrap().into_iter().next() {
        return Err(error);
    }
    let mut outputs = collected_outputs.into_inner().unwrap();
    outputs.sort_by_key(|&(index, phase, _)| (index, phase));
    let mut mapped_reports = collected_mapped.into_inner().unwrap();
    if mapped_reports.is_empty() {
        for (_, _, bytes) in outputs {
            writer.write_all(&bytes).map_err(|error| error.to_string())?;
        }
    } else {
        mapped_reports.sort_by_key(|&(index, _)| index);
        let mut out_iter = outputs.into_iter().peekable();
        let mut map_iter = mapped_reports.into_iter().peekable();
        let mut emitted_whole_file = FxHashSet::default();
        for (index, &(file, _)) in work.iter().enumerate() {
            while let Some((_, _, bytes)) = out_iter.next_if(|&(i, _, _)| i == index) {
                writer.write_all(&bytes).map_err(|error| error.to_string())?;
            }
            if !file.is_content_mapper_supplemental() {
                emitted_whole_file.clear();
            }
            while let Some((_, mapped)) = map_iter.next_if(|&(i, _)| i == index) {
                for diagnostic in mapped {
                    if diagnostic.range == Some(WHOLE_FILE) && diagnostic.labeled_ranges.is_empty()
                    {
                        if emitted_whole_file.contains(&diagnostic) {
                            continue;
                        }
                        emit(&diagnostic, writer)?;
                        emitted_whole_file.insert(diagnostic);
                    } else {
                        emit(&diagnostic, writer)?;
                    }
                }
            }
        }
    }
    writer.write_all(&global_output).map_err(|error| error.to_string())?;
    merge_timings(timings, pool_timings.into_inner().unwrap());
    Ok(())
}

/// Runs the configured rules on one file. Rules see a content-mapped file's virtual text: a report is kept only when
/// both its start and its end map into the original file, so reports on code that only the mapper wrote are dropped.
fn lint_one(
    program: &'static Program,
    file: P<SourceFile>,
    configured: &[ConfiguredRule],
    options: Options,
    checker: &mut tsrs_checker::Checker,
    output: &mut Vec<u8>,
    mapped: &mut Vec<Diagnostic>,
    timings: &mut BTreeMap<String, (u64, u64)>,
) -> Result<(), String> {
    if configured.is_empty() {
        return Ok(());
    }
    if !file.is_content_mapped() {
        for diagnostic in lint_file(program, file, configured, options, checker, timings)? {
            emit(&diagnostic, output)?;
        }
        return Ok(());
    }
    let Some(span_map) = file.span_map() else {
        // The empty placeholder of a failed transform: the mapper's error is already reported.
        return Ok(());
    };
    let segments = span_map.segments();
    let ignored = ignored_virtual_ranges(file);
    let debug_mapping =
        std::env::var("TSRS_LINT_DEBUG_MAPPING").is_ok_and(|v| !v.is_empty() && v != "0");
    for diagnostic in lint_file(program, file, configured, options, checker, timings)? {
        if debug_mapping {
            print_mapping(&diagnostic, file.text(), &segments);
        }
        if let Some(&(pos, end)) =
            diagnostic.range.filter(|&range| range != WHOLE_FILE).and_then(|range| {
                ignored.iter().find(|&&(pos, end)| range.pos >= pos && range.pos < end)
            })
        {
            if debug_mapping {
                eprintln!(
                    "tsrs-lint mapping: dropped by an Ignore directive on virtual [{pos}, {end})"
                );
            }
            continue;
        }
        if let Some(diagnostic) = to_original_file(diagnostic, &segments, file) {
            mapped.push(diagnostic);
        }
    }
    Ok(())
}

/// `TSRS_LINT_DEBUG_MAPPING`: prints each rule report on a content-mapped file with its virtual text and the segments
/// that it touches to stderr, to find out why a report was kept or dropped.
fn print_mapping(diagnostic: &Diagnostic, text: &str, segments: &[Segment]) {
    let Some(range) = diagnostic.range else {
        return;
    };
    let touched: Vec<_> = segments
        .iter()
        .filter(|s| s.virtual_start <= range.end && s.virtual_end >= range.pos)
        .map(|s| (s.virtual_start, s.virtual_end, s.original_start, s.original_end, s.kind.0))
        .collect();
    eprintln!(
        "tsrs-lint mapping: {} virtual [{}, {}) {:?} segments (virtual start, end, original start, end, kind) {touched:?}",
        diagnostic.rule.as_deref().unwrap_or_default(),
        range.pos,
        range.end,
        text.get(range.pos as usize..range.end as usize).unwrap_or_default(),
    );
}

/// Whether a program reads `path` without a content mapper: a script or a JSON file.
fn has_script_extension(path: &str) -> bool {
    tsrs_core::get_script_kind_from_file_name(path) != tsrs_core::ScriptKind::Unknown
}

/// Drops TS18068 when `--runExternalCode` is off.
///
/// Without `--runExternalCode`, TypeScript substitutes an empty placeholder for each content-mapped file that the
/// program loads and reports TS18068. The remaining files are what oxlint lints when it does not run external code
/// (such as in `oxlint --lsp`), so this error does not stop the program. With `--runExternalCode`, any TS18068 is an
/// unexpected failure and is kept. Public for the integration tests.
pub fn without_run_external_code_error(
    diagnostics: Vec<P<TsDiagnostic>>,
    run_external_code: bool,
) -> Vec<P<TsDiagnostic>> {
    if run_external_code {
        return diagnostics;
    }
    let code = tsrs_diagnostics::CONTENT_MAPPERS_REQUIRE_THE_RUN_EXTERNAL_CODE_COMMAND_LINE_FLAG_TO_BE_ENABLED
        .code();
    diagnostics.into_iter().filter(|d| d.code() != code).collect()
}

/// The virtual ranges of the mapper's Ignore directives. A mapper sends these for the directives that a user writes,
/// such as Vue's `@vue-ignore`, and for generated code without a verified mapping. The compiler drops a type error
/// that starts in one of these ranges (`apply_content_mapper_diagnostic_directives`), and a rule report that starts in
/// one is dropped too. Expect directives (`@vue-expect-error`) count only type errors as their use, so they do not
/// drop rule reports.
fn ignored_virtual_ranges(file: P<SourceFile>) -> Vec<(u32, u32)> {
    file.diagnostic_directives()
        .iter()
        .filter(|directive| directive.policy == tsrs_ast::MappedDiagnosticDirectivePolicy::Ignore)
        .filter_map(|directive| {
            Some((directive.virtual_range.source_pos()?, directive.virtual_range.source_end()?))
        })
        .collect()
}

/// The range of a rule report on the whole file, such as a missing `strictNullChecks`, or a report whose labels give the
/// places. It is not a place in the virtual text. Each output of a file runs the same rules, so equal reports on the
/// whole file without labels are emitted only once across the outputs of one file.
const WHOLE_FILE: Range = Range { pos: 0, end: 0 };

/// Moves a rule report on a content-mapped file to the original file, or drops it when it is on code that the mapper
/// generated. The rule follows Volar's for diagnostics (`SourceMap.findMatchingStartEnd` with `fallbackToAnyMatch`):
/// both the start and the end must map into the original text, preferably through the same segment. Unlike Volar, an
/// offset inside an atom does not map (`map_offset`). In addition, a non-empty range must cover some mapped text: a
/// range between two segments maps through their touching ends, but it covers only generated code. A label that does
/// not map is dropped, and the report is kept. A report on the whole file (`WHOLE_FILE`) keeps its range, and is
/// dropped only if it has labels and none of them maps. Fixes and suggestions are dropped: their edits are on the
/// virtual text.
fn to_original_file(
    mut diagnostic: Diagnostic,
    segments: &[Segment],
    file: P<SourceFile>,
) -> Option<Diagnostic> {
    let range = diagnostic.range?;
    if range != WHOLE_FILE {
        diagnostic.range = Some(original_lint_range(segments, range)?);
    }
    let labels = diagnostic.labeled_ranges.len();
    diagnostic.labeled_ranges.retain_mut(|label| {
        original_lint_range(segments, label.range).is_some_and(|range| {
            label.range = range;
            true
        })
    });
    if range == WHOLE_FILE && labels > 0 && diagnostic.labeled_ranges.is_empty() {
        return None;
    }
    diagnostic.fixes.clear();
    diagnostic.suggestions.clear();
    diagnostic.file_path = Some(file.original_file_name().into());
    Some(diagnostic)
}

/// The original range that a rule report on the virtual `range` moves to (`to_original_file`). Public for the
/// integration tests.
pub fn original_lint_range(segments: &[Segment], range: Range) -> Option<Range> {
    // The compiler accepts only sorted segments that do not overlap, so they are also sorted by their ends.
    if range.end > range.pos
        && !segments[segments.partition_point(|s| s.virtual_end <= range.pos)..]
            .iter()
            .take_while(|s| s.virtual_start < range.end)
            .any(|s| s.virtual_end > s.virtual_start)
    {
        return None;
    }
    for segment in segments_at(segments, range.pos) {
        if let (Some(pos), Some(end)) =
            (map_offset(segment, range.pos), map_offset(segment, range.end))
            && end >= pos
        {
            return Some(Range { pos, end });
        }
    }
    // A start that is also the end of the previous segment maps through the next one first, and an end that is also
    // the start of the next segment maps through the previous one first, as Volar prefers. As in Volar's
    // `fallbackToAnyMatch`, the next mapped start is tried when no mapped end comes after a start.
    segments_at(segments, range.pos).rev().filter_map(|s| map_offset(s, range.pos)).find_map(
        |pos| {
            segments_at(segments, range.end)
                .filter_map(|s| map_offset(s, range.end))
                .find(|&end| end >= pos)
                .map(|end| Range { pos, end })
        },
    )
}

/// The segments whose virtual range contains `offset`, ends included, in order.
fn segments_at(segments: &[Segment], offset: u32) -> impl DoubleEndedIterator<Item = &Segment> {
    let after = segments.partition_point(|segment| segment.virtual_start <= offset);
    let mut first = after;
    while first > 0 && segments[first - 1].virtual_end >= offset {
        first -= 1;
    }
    segments[first..after].iter()
}

/// Volar's `translateOffset`: a verbatim segment maps each position, and a segment whose virtual and original texts
/// differ (an atom or an alias) maps only its two ends. So a report inside generated code that the mapper attributes
/// as a whole to some original text, such as an event handler wrapper attributed to its tag name, does not map.
fn map_offset(segment: &Segment, offset: u32) -> Option<u32> {
    if offset < segment.virtual_start || offset > segment.virtual_end {
        return None;
    }
    if segment.kind == SegmentKind::VERBATIM {
        return Some(segment.original_start + (offset - segment.virtual_start));
    }
    if offset == segment.virtual_start {
        Some(segment.original_start)
    } else if offset == segment.virtual_end {
        Some(segment.original_end)
    } else {
        None
    }
}

fn merge_timings(into: &mut BTreeMap<String, (u64, u64)>, from: BTreeMap<String, (u64, u64)>) {
    for (name, (duration, calls)) in from {
        let entry = into.entry(name).or_default();
        entry.0 = entry.0.saturating_add(duration);
        entry.1 += calls;
    }
}

/// Whether the rules of a file share the types they ask for (`Checker::remember_types_at_locations`);
/// `TSRS_LINT_TYPE_MEMO=0` turns it off.
fn share_types_between_rules() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TSRS_LINT_TYPE_MEMO").is_none_or(|value| value != "0"))
}

struct ListenerCache {
    generation: u32,
    entries: Vec<(u32, u64)>,
}

impl ListenerCache {
    fn new() -> Self {
        Self { generation: 0, entries: vec![(0, 0); crate::rule::Listener::SLOT_COUNT] }
    }

    fn next_generation(&mut self) -> u32 {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.entries.fill((0, 0));
            self.generation = 1;
        }
        self.generation
    }
}

thread_local! {
    static LISTENER_CACHE: std::cell::RefCell<ListenerCache> =
        std::cell::RefCell::new(ListenerCache::new());
}

fn lint_file(
    program: &'static Program,
    file: P<SourceFile>,
    configured: &[ConfiguredRule],
    options: Options,
    checker: &mut tsrs_checker::Checker,
    timings: &mut BTreeMap<String, (u64, u64)>,
) -> Result<Vec<Diagnostic>, String> {
    checker.remember_types_at_locations(share_types_between_rules());
    let result = run_rules(program, file, configured, options, checker, timings);
    checker.remember_types_at_locations(false);
    result
}

fn run_rules(
    program: &'static Program,
    file: P<SourceFile>,
    configured: &[ConfiguredRule],
    options: Options,
    checker: &mut tsrs_checker::Checker,
    timings: &mut BTreeMap<String, (u64, u64)>,
) -> Result<Vec<Diagnostic>, String> {
    let mut diagnostics = Vec::new();
    let mut rules = Vec::with_capacity(configured.len());
    for config in configured {
        let start = options.debug_timings.then(Instant::now);
        let mut rule = crate::registry::create_rule(config)?;
        rule.initialize(&mut RuleContext {
            source_file: file,
            program,
            checker,
            rule_name: &config.name,
            options,
            diagnostics: &mut diagnostics,
        });
        if let Some(start) = start {
            let entry = timings.entry(config.name.clone()).or_default();
            entry.0 = entry
                .0
                .saturating_add(u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX));
            entry.1 += 1;
        }
        rules.push((config.name.as_str(), rule));
    }
    let mut run_rule = |index: usize,
                        listener: crate::rule::Listener,
                        node: P<tsrs_ast::Node>,
                        rules: &mut [(&str, Box<dyn crate::rule::Rule>)],
                        diagnostics: &mut Vec<Diagnostic>| {
        let (name, rule) = &mut rules[index];
        let start = options.debug_timings.then(Instant::now);
        let mut context = RuleContext {
            source_file: file,
            program,
            checker,
            rule_name: name,
            options,
            diagnostics,
        };
        rule.visit(listener, node, &mut context);
        if let Some(start) = start {
            let entry = timings.entry((*name).into()).or_default();
            entry.0 = entry
                .0
                .saturating_add(u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX));
            entry.1 += 1;
        }
    };
    if rules.len() <= 64 {
        // Rules never re-enter `lint_file` on the same thread, so holding the thread-local borrow for the walk is safe.
        LISTENER_CACHE.with_borrow_mut(|cache| {
            let generation = cache.next_generation();
            let entries = &mut cache.entries;
            visit_lint_nodes(file, &mut |listener, node| {
                let entry = &mut entries[listener.slot()];
                let mut mask = if entry.0 == generation {
                    entry.1
                } else {
                    let mut computed = 0u64;
                    for (index, (_, rule)) in rules.iter().enumerate() {
                        if rule.listens_to(listener) {
                            computed |= 1u64 << index;
                        }
                    }
                    *entry = (generation, computed);
                    computed
                };
                while mask != 0 {
                    let index = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    run_rule(index, listener, node, &mut rules, &mut diagnostics);
                }
            });
        });
    } else {
        let mut listeners = FxHashMap::default();
        visit_lint_nodes(file, &mut |listener, node| {
            let active: &mut Vec<usize> = listeners.entry(listener).or_insert_with(|| {
                rules
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (_, rule))| rule.listens_to(listener).then_some(index))
                    .collect()
            });
            for &index in active.iter() {
                run_rule(index, listener, node, &mut rules, &mut diagnostics);
            }
        });
    }
    Ok(diagnostics)
}

// Oxlint shows every type-check diagnostic as an error, so suggestions (which compiler plugins such as Effect's
// language service add, and which do not fail their `tsc`) stay out. Messages stay in.
fn is_suggestion(diagnostic: P<TsDiagnostic>) -> bool {
    diagnostic.category() == tsrs_diagnostics::Category::Suggestion
}

// `unmapped` collects the type errors of a content-mapped file that have no location in the original file.
fn report_type_errors(
    diagnostics: &[P<TsDiagnostic>],
    file: P<SourceFile>,
    writer: &mut dyn Write,
    unmapped: &mut Vec<P<TsDiagnostic>>,
) -> Result<(), String> {
    for diagnostic in tsrs_compiler::sort_and_deduplicate_diagnostics(diagnostics) {
        report_type_error(diagnostic, file, writer, unmapped)?;
    }
    Ok(())
}

fn report_type_error(
    diagnostic: P<TsDiagnostic>,
    file: P<SourceFile>,
    writer: &mut dyn Write,
    unmapped: &mut Vec<P<TsDiagnostic>>,
) -> Result<(), String> {
    if diagnostic.file().is_none_or(|f| f.file_name() != file.file_name())
        || is_suggestion(diagnostic)
    {
        return Ok(());
    }
    let range = original_range(diagnostic, file);
    if range.is_none() && file.span_map().is_some() && diagnostic.loc().is_some() {
        // `get_semantic_diagnostics_with_checker` skips `filter_and_sort_diagnostics`, which drops unused generated helpers.
        if !diagnostic.reports_unnecessary() || !diagnostic.source().is_empty() {
            unmapped.push(diagnostic);
        }
        return Ok(());
    }
    emit(
        &Diagnostic {
            range,
            message: RuleMessage {
                id: diagnostic_id(diagnostic),
                description: message_text(diagnostic)?,
                help: String::new(),
            },
            file_path: Some(file.original_file_name().into()),
            category: Some(diagnostic.category().name().to_owned()),
            ..Default::default()
        },
        writer,
    )
}

// As TypeScript's language server does, the type errors in code that the mapper generated are reported as one
// diagnostic at the start of the original file. The help lists each error with its line of generated code, as the
// CLI's diagnostic writer shows that code. The category is an error if one of the errors is.
fn report_unmapped_type_errors(
    file: P<SourceFile>,
    unmapped: &[P<TsDiagnostic>],
    writer: &mut dyn Write,
) -> Result<(), String> {
    let Some(&first) = unmapped.first() else {
        return Ok(());
    };
    let mapper = file.content_mapper();
    let mut help = format!(
        "This location is in code generated by the content mapper '{mapper}' and has no corresponding location in the original file."
    );
    let message = if let [diagnostic] = unmapped {
        let _ = write!(
            help,
            "\nGenerated code: `{}`",
            generated_line(file.text(), diagnostic.pos().unwrap_or_default())
        );
        RuleMessage { id: diagnostic_id(first), description: message_text(first)?, help }
    } else {
        for &diagnostic in unmapped {
            let _ = write!(
                help,
                "\n{}: {}\n  Generated code: `{}`",
                diagnostic_id(diagnostic),
                message_text(diagnostic)?,
                generated_line(file.text(), diagnostic.pos().unwrap_or_default())
            );
        }
        RuleMessage {
            id: "generated-code".into(),
            description: format!(
                "{} type errors are in code that the content mapper '{mapper}' generated.",
                unmapped.len()
            ),
            help,
        }
    };
    let category = if unmapped
        .iter()
        .any(|diagnostic| diagnostic.category() == tsrs_diagnostics::Category::Error)
    {
        tsrs_diagnostics::Category::Error
    } else {
        first.category()
    };
    emit(
        &Diagnostic {
            range: Some(Range { pos: 0, end: 0 }),
            message,
            file_path: Some(file.original_file_name().into()),
            category: Some(category.name().to_owned()),
            ..Default::default()
        },
        writer,
    )
}

fn generated_line(text: &str, pos: u32) -> String {
    let mut pos = (pos as usize).min(text.len());
    while !text.is_char_boundary(pos) {
        pos -= 1;
    }
    let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    let end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
    let line = text[start..end].trim();
    if line.chars().count() > 120 {
        format!("{}...", line.chars().take(120).collect::<String>())
    } else {
        line.to_owned()
    }
}

// Global diagnostics have no file, so tsgolint reports them against the program's tsconfig, without a range.
fn report_global_error(
    diagnostic: P<TsDiagnostic>,
    config_file_path: &str,
    writer: &mut dyn Write,
) -> Result<(), String> {
    if is_suggestion(diagnostic) {
        return Ok(());
    }
    emit(
        &Diagnostic {
            message: RuleMessage {
                id: diagnostic_id(diagnostic),
                description: message_text(diagnostic)?,
                help: String::new(),
            },
            file_path: (!config_file_path.is_empty()).then(|| config_file_path.to_owned()),
            category: Some(diagnostic.category().name().to_owned()),
            ..Default::default()
        },
        writer,
    )
}

// The code of a diagnostic with its prefix, as `tsc` prints it (`diagnosticwriter.go` `diagnosticPrefix`): `"TS"` for
// a compiler diagnostic, or `diagnostic.source()` when it is not empty.
fn diagnostic_id(diagnostic: P<TsDiagnostic>) -> String {
    let source = diagnostic.source();
    let prefix = if source.is_empty() { "TS" } else { source };
    format!("{prefix}{}", diagnostic.code())
}

// The message of a diagnostic with its message chain, one line for each message, as `tsc` prints it.
fn message_text(diagnostic: P<TsDiagnostic>) -> Result<String, String> {
    let mut message = Vec::new();
    tsrs_compiler::diagnosticwriter::write_flattened_diagnostic_message(
        &mut message,
        diagnostic,
        "\n",
    );
    tsrs_core::utf8::into_string(message).map_err(|err| err.to_string())
}

fn report_config_error(
    diagnostic: P<TsDiagnostic>,
    config_path: &str,
    program_diagnostic: bool,
    writer: &mut dyn Write,
) -> Result<(), String> {
    // The help has the message chain, as `tsc` prints it: the reason that a content mapper could not be initialized,
    // for example, is in the chain of TS18099.
    let mut help = message_text(diagnostic)?;
    if program_diagnostic && help.contains("Please remove it from your configuration.") {
        help.push_str(
            "\nSee https://github.com/oxc-project/tsgolint/issues/351 for more information.",
        );
    }
    emit(
        &Diagnostic {
            range: diagnostic_range(diagnostic),
            message: RuleMessage {
                id: "tsconfig-error".into(),
                description: "Invalid tsconfig".into(),
                help,
            },
            file_path: Some(
                diagnostic
                    .file()
                    .map_or_else(|| config_path.to_owned(), |f| f.file_name().to_owned()),
            ),
            ..Default::default()
        },
        writer,
    )
}

fn diagnostic_range(diagnostic: P<TsDiagnostic>) -> Option<Range> {
    Some(Range { pos: diagnostic.pos()?, end: diagnostic.end()? })
}

// A compiler diagnostic on a content-mapped file has a range in the mapper's virtual text: as the CLI's diagnostic
// writer does, it is reported at the original range. It has no range when it lies in synthesized code, and
// `report_unmapped_type_errors` reports it. A mapper's own diagnostics (they have a source) already carry original
// ranges.
fn original_range(diagnostic: P<TsDiagnostic>, file: P<SourceFile>) -> Option<Range> {
    let Some(span_map) = file.span_map().filter(|_| diagnostic.source().is_empty()) else {
        return diagnostic_range(diagnostic);
    };
    let (loc, fidelity) = span_map.virtual_to_original_span(diagnostic.loc()?);
    if fidelity == tsrs_spanmap::Fidelity::None {
        return None;
    }
    Some(Range { pos: loc.source_pos()?, end: loc.source_end()? })
}

pub(crate) fn emit(diagnostic: &Diagnostic, writer: &mut dyn Write) -> Result<(), String> {
    protocol::write_diagnostic(writer, diagnostic).map_err(|e| e.to_string())
}

#[expect(clippy::implicit_hasher, reason = "Public for the integration tests.")]
pub fn find_tsconfig(
    file: &str,
    host: &ConfigHost,
    configs: &mut FxHashMap<tspath::Path, Option<ParsedCommandLine>>,
) -> Option<String> {
    find_tsconfig_match(file, host, configs).map(|(path, _)| path)
}

struct TypeDirectives {
    files: FxHashSet<tspath::Path>,
    resolutions: tsrs_module::TypeRefDirectiveResolutionCache,
}

struct TypeDirectiveHost<'a> {
    fs: &'a dyn FS,
    directory: &'a str,
}

impl tsrs_module::ResolutionHost for TypeDirectiveHost<'_> {
    fn fs(&self) -> &dyn FS {
        self.fs
    }

    fn get_current_directory(&self) -> &str {
        self.directory
    }
}

// Mirror the file loader's automatic type directives: a name may resolve through typeRoots,
// a package, or an extensionless path. Only the configured program can confirm membership.
fn resolve_type_directives(host: &ConfigHost, options: P<CompilerOptions>) -> TypeDirectives {
    let directory = tspath::get_directory_path(&options.config_file_path);
    let containing_file =
        tspath::combine_paths(&directory, &[tsrs_module::INFERRED_TYPES_CONTAINING_FILE]);
    let resolution_host = TypeDirectiveHost { fs: &*host.fs, directory: &directory };
    let mut resolver_options = tsrs_module::ResolverOptions::new(&resolution_host, options);
    resolver_options.package_json_cache =
        Some(host.shared.package_json_cache(&host.cwd, &*host.fs));
    let resolver = tsrs_module::new_resolver(resolver_options);
    let files = tsrs_module::get_automatic_type_directive_names(&options, &directory, &*host.fs)
        .into_iter()
        .filter_map(|name| {
            let (resolved, _) = resolver.resolve_type_reference_directive(
                &name,
                &containing_file,
                ModuleKind::NONE,
                None,
            );
            resolved.is_resolved().then(|| {
                tspath::to_path(
                    resolved.resolved_file_name,
                    &directory,
                    host.fs.use_case_sensitive_file_names(),
                )
            })
        })
        .collect();
    TypeDirectives { files, resolutions: resolver.type_ref_directive_resolution_cache }
}

fn parallel_for_chunks<T: Send>(
    slice: &mut [T],
    min_chunk: usize,
    visit: impl Fn(usize, &mut [T]) + Sync,
) {
    let pool = tsrs_compiler::worker_pool();
    let workers = pool.current_num_threads();
    if slice.len() <= min_chunk || workers <= 1 {
        visit(0, slice);
        return;
    }
    let chunk_size = slice.len().div_ceil(workers).max(min_chunk);
    let visit = &visit;
    pool.scope(|scope| {
        for (chunk_index, chunk) in slice.chunks_mut(chunk_size).enumerate() {
            let start = chunk_index * chunk_size;
            scope.spawn(move |_| visit(start, chunk));
        }
    });
}

/// Maps every requested file to its tsconfig program (or `unmatched`), sharing upward directory probes across files in
/// the same directory and matching the common direct-root hit in parallel.
fn discover_programs(
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
    cwd: &str,
    host: &ConfigHost,
    request_region: &tsrs_core::arena::Region,
) -> (
    BTreeMap<String, Vec<(String, bool)>>,
    Vec<String>,
    FxHashMap<tspath::Path, Option<ParsedCommandLine>>,
) {
    let mut programs: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    let mut unmatched = Vec::new();
    let mut config_cache: FxHashMap<tspath::Path, Option<ParsedCommandLine>> = FxHashMap::default();
    if file_configs.is_empty() {
        return (programs, unmatched, config_cache);
    }
    let paths: Vec<&str> = file_configs.keys().map(String::as_str).collect();
    let mut resolved: Vec<(String, String)> = vec![(String::new(), String::new()); paths.len()];
    parallel_for_chunks(&mut resolved, 256, |start, chunk| {
        for (offset, slot) in chunk.iter_mut().enumerate() {
            let full = tspath::get_normalized_absolute_path(paths[start + offset], cwd);
            let dir = tspath::get_directory_path(&full);
            *slot = (full, dir);
        }
    });

    // Collect every unique file directory and its ancestor chain (stopping at `.../node_modules`), then probe each
    // directory once in parallel for `tsconfig.json` / `jsconfig.json`.
    let mut all_dirs: Vec<String> = Vec::new();
    let mut dir_index: FxHashMap<String, usize> = FxHashMap::default();
    let mut file_dir_idx = Vec::with_capacity(resolved.len());
    for (_, dir) in &resolved {
        let start_idx = if let Some(&idx) = dir_index.get(dir.as_str()) {
            idx
        } else {
            let idx = all_dirs.len();
            dir_index.insert(dir.clone(), idx);
            all_dirs.push(dir.clone());
            let mut cur = dir.clone();
            while !cur.ends_with("/node_modules") {
                let parent = tspath::get_directory_path(&cur);
                if parent == cur || dir_index.contains_key(parent.as_str()) {
                    break;
                }
                let next_idx = all_dirs.len();
                dir_index.insert(parent.clone(), next_idx);
                all_dirs.push(parent.clone());
                cur = parent;
            }
            idx
        };
        file_dir_idx.push(start_idx);
    }
    let mut local_configs: Vec<Option<String>> = vec![None; all_dirs.len()];
    parallel_for_chunks(&mut local_configs, 64, |start, chunk| {
        for (offset, slot) in chunk.iter_mut().enumerate() {
            let dir = &all_dirs[start + offset];
            for name in ["tsconfig.json", "jsconfig.json"] {
                let candidate = tspath::combine_paths(dir, &[name]);
                if host.fs.file_exists(&candidate) {
                    *slot = Some(candidate);
                    break;
                }
            }
        }
    });
    let mut nearest_by_idx: Vec<Option<Option<String>>> = vec![None; all_dirs.len()];
    let mut walk = Vec::new();
    for start_idx in 0..all_dirs.len() {
        if nearest_by_idx[start_idx].is_some() {
            continue;
        }
        walk.clear();
        let mut cur = start_idx;
        let found = loop {
            if let Some(cached) = &nearest_by_idx[cur] {
                break cached.clone();
            }
            walk.push(cur);
            if let Some(local) = &local_configs[cur] {
                break Some(local.clone());
            }
            let dir = &all_dirs[cur];
            if dir.ends_with("/node_modules") {
                break None;
            }
            let parent = tspath::get_directory_path(dir);
            if parent == *dir {
                break None;
            }
            let Some(&parent_idx) = dir_index.get(parent.as_str()) else {
                break None;
            };
            cur = parent_idx;
        };
        for &idx in &walk {
            nearest_by_idx[idx] = Some(found.clone());
        }
    }
    let case_sensitive = host.fs.use_case_sensitive_file_names();
    let nearest_by_idx: Vec<Option<(String, tspath::Path)>> = nearest_by_idx
        .into_iter()
        .map(|entry| {
            entry.flatten().map(|path| {
                let key = tspath::to_path(&path, &host.cwd, case_sensitive);
                (path, key)
            })
        })
        .collect();
    let mut dir_nearest: FxHashMap<String, Option<String>> =
        FxHashMap::with_capacity_and_hasher(all_dirs.len(), rustc_hash::FxBuildHasher);
    for (dir, entry) in all_dirs.into_iter().zip(&nearest_by_idx) {
        dir_nearest.insert(dir, entry.as_ref().map(|(path, _)| path.clone()));
    }

    // Run config parsing inside `worker_pool` so `tsrs_vfs::vfsmatch`'s `rayon::scope` reuses it instead of spawning
    // rayon's global thread pool alongside it.
    tsrs_compiler::worker_pool().install(|| {
        let _scope = request_region.enter();
        for &dir_idx in &file_dir_idx {
            let Some((config_path, config_key)) = &nearest_by_idx[dir_idx] else {
                continue;
            };
            if config_cache.contains_key(config_key) {
                continue;
            }
            let (config, diagnostics) =
                parse_config(config_path, host.existing_options.as_ref(), host, &host.shared);
            let entry = config.filter(|_| diagnostics.is_empty());
            if let Some(config) = &entry {
                // Pre-warm lazy path maps before parallel matching reads them.
                config.file_names_by_path();
            }
            config_cache.insert(config_key.clone(), entry);
        }
    });

    let mut matched = vec![FastMatch::None; paths.len()];
    parallel_for_chunks(&mut matched, 256, |start, chunk| {
        for (offset, slot) in chunk.iter_mut().enumerate() {
            let i = start + offset;
            let Some((start_path, config_key)) = &nearest_by_idx[file_dir_idx[i]] else {
                *slot = FastMatch::None;
                continue;
            };
            let Some(Some(config)) = config_cache.get(config_key) else {
                *slot = FastMatch::Fallback;
                continue;
            };
            let file = &resolved[i].0;
            if !config.file_names().is_empty()
                && (config.compiler_options().is_none_or(|options| !options.composite.is_true())
                    || config.possibly_matches_file_name(file))
            {
                let file_path = tspath::to_path(file, &host.cwd, case_sensitive);
                if config.file_names_by_path().contains_key(&file_path) {
                    *slot = FastMatch::Matched(start_path.clone());
                    continue;
                }
            }
            *slot = FastMatch::Fallback;
        }
    });

    tsrs_compiler::worker_pool().install(|| {
        let _scope = request_region.enter();
        for (i, result) in matched.into_iter().enumerate() {
            let path = paths[i];
            match result {
                FastMatch::Matched(config_path) => {
                    programs.entry(config_path).or_default().push((path.to_owned(), false));
                }
                FastMatch::None => {
                    if has_script_extension(path) {
                        unmatched.push(path.to_owned());
                    }
                }
                FastMatch::Fallback => {
                    match find_tsconfig_match_with_cache(
                        &resolved[i].0,
                        host,
                        &mut config_cache,
                        Some(&dir_nearest),
                    ) {
                        Some((config_path, candidate)) => {
                            programs
                                .entry(config_path)
                                .or_default()
                                .push((path.to_owned(), candidate));
                        }
                        None if has_script_extension(path) => unmatched.push(path.to_owned()),
                        // A file in a foreign format (such as `.vue`) that no tsconfig includes has no content mapper
                        // to transform it: the inferred program would parse it as TypeScript, so it is not linted.
                        None => {}
                    }
                }
            }
        }
    });
    (programs, unmatched, config_cache)
}

#[derive(Clone)]
enum FastMatch {
    Matched(String),
    None,
    Fallback,
}

/// Prefer a root, then an extension-shadowed file, then a declaration resolved through
/// `compilerOptions.types`. A true second field means `lint_program` must confirm that
/// the program actually contains the file before using its options.
fn find_tsconfig_match(
    file: &str,
    host: &ConfigHost,
    configs: &mut FxHashMap<tspath::Path, Option<ParsedCommandLine>>,
) -> Option<(String, bool)> {
    find_tsconfig_match_with_cache(file, host, configs, None)
}

fn find_tsconfig_match_with_cache(
    file: &str,
    host: &ConfigHost,
    configs: &mut FxHashMap<tspath::Path, Option<ParsedCommandLine>>,
    dir_nearest: Option<&FxHashMap<String, Option<String>>>,
) -> Option<(String, bool)> {
    let mut next = compute_config_file_name_cached(file, false, host, dir_nearest);
    let mut visited = FxHashSet::default();
    let file_path = tspath::to_path(file, &host.cwd, host.fs.use_case_sensitive_file_names());
    let mut shadowed_match: Option<String> = None;
    let declaration = tspath::is_declaration_file_name(file);
    let mut type_configs = Vec::new();
    while let Some(config_path) = next {
        let mut queue = VecDeque::from([config_path.clone()]);
        let mut disable_solution_searching = false;
        while let Some(path) = queue.pop_front() {
            if !visited.insert(path.clone()) {
                continue;
            }
            let config_path_key =
                tspath::to_path(&path, &host.cwd, host.fs.use_case_sensitive_file_names());
            let config = configs.entry(config_path_key).or_insert_with(|| {
                let (config, diagnostics) =
                    parse_config(&path, host.existing_options.as_ref(), host, &host.shared);
                config.filter(|_| diagnostics.is_empty())
            });
            if let Some(config) = config {
                if path == config_path {
                    disable_solution_searching = config
                        .compiler_options()
                        .is_some_and(|options| options.disable_solution_searching.is_true());
                }
                if !config.file_names().is_empty()
                    && (config
                        .compiler_options()
                        .is_none_or(|options| !options.composite.is_true())
                        || config.possibly_matches_file_name(file))
                {
                    if config.file_names_by_path().contains_key(&file_path) {
                        return Some((path, false));
                    }
                    if shadowed_match.is_none()
                        && config.extension_shadowed_file_names_by_path().contains_key(&file_path)
                    {
                        shadowed_match = Some(path);
                    }
                }
                if declaration
                    && !config.file_names().is_empty()
                    && let Some(options) = config.compiler_options()
                    && options.types.as_ref().is_some_and(|types| !types.is_empty())
                {
                    type_configs.push(options);
                }
                queue.extend(config.resolved_project_reference_paths().iter().cloned());
            }
        }
        if disable_solution_searching {
            break;
        }
        next = compute_config_file_name_cached(&config_path, true, host, dir_nearest);
    }
    if let Some(path) = shadowed_match {
        return Some((path, true));
    }
    // Only resolve types for otherwise unmatched declarations, once per config per request.
    for options in type_configs {
        let path = &options.config_file_path;
        let mut cache = host.shared.type_directives.lock().unwrap();
        let directives =
            cache.entry(path.clone()).or_insert_with(|| resolve_type_directives(host, options));
        if directives.files.contains(&file_path) {
            return Some((path.clone(), true));
        }
    }
    None
}

fn compute_config_file_name_cached(
    file: &str,
    skip_directory: bool,
    host: &ConfigHost,
    dir_nearest: Option<&FxHashMap<String, Option<String>>>,
) -> Option<String> {
    if let Some(dir_nearest) = dir_nearest {
        let directory = tspath::get_directory_path(file);
        if skip_directory {
            if file.ends_with("/tsconfig.json") {
                let jsconfig = tspath::combine_paths(&directory, &["jsconfig.json"]);
                if host.fs.file_exists(&jsconfig) {
                    return Some(jsconfig);
                }
            }
            if directory.ends_with("/node_modules") {
                return None;
            }
            let parent = tspath::get_directory_path(&directory);
            if parent == directory {
                return None;
            }
            if let Some(cached) = dir_nearest.get(parent.as_str()) {
                return cached.clone();
            }
        } else if let Some(cached) = dir_nearest.get(directory.as_str()) {
            return cached.clone();
        }
    }
    compute_config_file_name(file, skip_directory, host)
}

fn compute_config_file_name(file: &str, skip_directory: bool, host: &ConfigHost) -> Option<String> {
    let mut directory = tspath::get_directory_path(file);
    let mut skip_tsconfig = skip_directory;
    let mut skip_jsconfig = skip_directory && !file.ends_with("/tsconfig.json");
    loop {
        for (name, skip) in [("tsconfig.json", skip_tsconfig), ("jsconfig.json", skip_jsconfig)] {
            if !skip {
                let path = tspath::combine_paths(&directory, &[name]);
                if host.fs.file_exists(&path) {
                    return Some(path);
                }
            }
        }
        if directory.ends_with("/node_modules") {
            return None;
        }
        let parent = tspath::get_directory_path(&directory);
        if parent == directory {
            return None;
        }
        directory = parent;
        skip_tsconfig = false;
        skip_jsconfig = false;
    }
}
