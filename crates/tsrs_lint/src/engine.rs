//! Program construction and headless lint execution.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use rustc_hash::{FxHashMap, FxHashSet};

use tsrs_ast::{Diagnostic as TsDiagnostic, SourceFile, SourceFileParseOptions};
use tsrs_compiler::{CompilerHost, Context, Program, ProgramOptions};
use tsrs_contentmapper as contentmapper;
use tsrs_core::json::Value;
use tsrs_core::tspath;
use tsrs_core::{
    CompilerOptions, JsxEmit, Locale, ModuleKind, ModuleResolutionKind, P, ScriptTarget, Tristate,
};
use tsrs_module::Resolver;
use tsrs_tsoptions::{
    ExtendedConfigCache, ExtendedConfigCacheEntry, ParseConfigHost, ParsedCommandLine,
};
use tsrs_vfs::{FS, bundled, cachedvfs, osvfs, wrapvfs};

use crate::payload::{ConfiguredRule, Payload};
use crate::protocol::{self, Diagnostic, MessageType, Range, RuleMessage};
use crate::provider::{NoExtraRules, RuleProvider};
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
    regions: Mutex<Vec<tsrs_core::arena::Region>>,
}

impl Shared {
    fn keep<T>(&self, first_chunk: usize, make: impl FnOnce() -> T) -> T {
        // Large slabs keep request-scoped data out of the standard slabs short-lived program regions share.
        let region = tsrs_core::arena::Region::new_in_large_slabs(first_chunk);
        let _scope = region.enter();
        let value = make();
        region.trim();
        self.regions.lock().unwrap().push(region);
        value
    }

    fn keep_option<T>(&self, first_chunk: usize, make: impl FnOnce() -> Option<T>) -> Option<T> {
        let region = tsrs_core::arena::Region::new_in_large_slabs(first_chunk);
        let value = {
            let _scope = region.enter();
            make()
        }?;
        region.trim();
        self.regions.lock().unwrap().push(region);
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
            && self.config.file_names_by_path().contains_key(&opts.path)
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
        let config =
            self.shared.keep(0, || self.host.get_resolved_project_reference(file_name, path));
        self.shared.references.load_or_store(file_name.into(), config).0
    }
}

pub struct ConfigHost {
    fs: Arc<dyn FS>,
    cwd: String,
    // The command-line options every tsconfig is parsed with.
    existing_options: Option<CompilerOptions>,
    shared: Arc<Shared>,
}

impl ConfigHost {
    pub fn new(fs: Arc<dyn FS>, cwd: String) -> Self {
        Self { fs, cwd, existing_options: None, shared: Arc::default() }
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

pub fn run(
    payload: &Payload,
    options: Options,
    cwd: &str,
    writer: &mut dyn Write,
) -> Result<(), String> {
    run_with_provider(payload, options, cwd, writer, &NoExtraRules)
}

pub fn run_with_provider(
    payload: &Payload,
    options: Options,
    cwd: &str,
    writer: &mut dyn Write,
    provider: &dyn RuleProvider,
) -> Result<(), String> {
    let overrides = Arc::new(payload.source_overrides.clone());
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
                overrides.contains_key(path) || osvfs::fs().file_exists(path)
            })),
            read_file: Some(Box::new(move |path| {
                if let Some(source) = read_overrides.get(path) {
                    return Some(source.clone());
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
                if !directory_overrides.is_empty() {
                    let prefix = format!("{}/", tspath::normalize_path(path).trim_end_matches('/'));
                    if directory_overrides.keys().any(|file| file.starts_with(&prefix)) {
                        return true;
                    }
                }
                osvfs::fs().directory_exists(path)
            })),
            get_accessible_entries: Some(Box::new(move |path| {
                let mut entries = osvfs::fs().get_accessible_entries(path);
                if !entries_overrides.is_empty() {
                    let prefix = format!("{}/", tspath::normalize_path(path).trim_end_matches('/'));
                    for file in entries_overrides.keys() {
                        if let Some(relative) = file.strip_prefix(&prefix) {
                            if let Some((directory, _)) = relative.split_once('/') {
                                entries.directories.push(directory.into());
                            } else {
                                entries.files.push(relative.into());
                            }
                        }
                    }
                    entries.files.sort_unstable();
                    entries.files.dedup();
                    entries.directories.sort_unstable();
                    entries.directories.dedup();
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
                if realpath_overrides.contains_key(path) {
                    path.into()
                } else {
                    osvfs::fs().realpath(path)
                }
            })),
            ..Default::default()
        },
    );
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(cachedvfs::from(Arc::new(fs))));
    let host = ConfigHost {
        existing_options: options
            .run_external_code
            .then(|| CompilerOptions { run_external_code: Tristate::True, ..Default::default() }),
        ..ConfigHost::new(Arc::clone(&fs), cwd.into())
    };
    let region = tsrs_core::arena::Region::new_scratch(1 << 20);
    // The inferred program's loader regions: each tsconfig program has its own.
    let regions = RequestRegions::default();
    run_in_region(payload, options, cwd, writer, fs, &host, &regions, &region, provider)
}

struct ProgramOwner {
    program: &'static Program,
    // Dropped after the program is freed.
    _content_mappers: Option<ContentMappers>,
}

impl Drop for ProgramOwner {
    fn drop(&mut self) {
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

#[expect(clippy::too_many_arguments, reason = "request context passed from run")]
fn run_in_region(
    payload: &Payload,
    options: Options,
    cwd: &str,
    writer: &mut dyn Write,
    fs: Arc<dyn FS>,
    host: &ConfigHost,
    regions: &RequestRegions,
    request_region: &tsrs_core::arena::Region,
    provider: &dyn RuleProvider,
) -> Result<(), String> {
    let mut programs: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    let mut unmatched = Vec::new();
    let mut file_configs = BTreeMap::new();
    let mut timings: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for config in &payload.configs {
        for path in &config.file_paths {
            file_configs.insert(tspath::normalize_slashes(path), config.rules.as_slice());
        }
    }
    for config in &payload.configs {
        for rule in &config.rules {
            if rule.name.contains('/') {
                if !provider.has_rule(&rule.name) {
                    return Err(format!("unknown rule: {}", rule.name));
                }
            } else {
                crate::registry::require_implemented(&rule.name)?;
            }
        }
    }
    let mut config_cache = FxHashMap::default();
    // Run discovery inside `worker_pool` so `tsrs_vfs::vfsmatch`'s `rayon::scope` reuses it instead of spawning
    // rayon's global thread pool alongside it.
    tsrs_compiler::worker_pool().install(|| {
        let _scope = request_region.enter();
        for path in file_configs.keys() {
            let resolved = tspath::get_normalized_absolute_path(path, cwd);
            match find_tsconfig_match(&resolved, host, &mut config_cache) {
                Some((config_path, candidate)) => {
                    programs.entry(config_path).or_default().push((path.clone(), candidate));
                }
                None => unmatched.push(path.clone()),
            }
        }
    });
    let shared = Arc::clone(&host.shared);
    let programs: Vec<(String, Vec<(String, bool)>)> = programs.into_iter().collect();
    let configs: Vec<Mutex<Option<ParsedCommandLine>>> = programs
        .iter()
        .map(|(config_path, _)| {
            let key =
                tspath::to_path(config_path, &host.cwd, host.fs.use_case_sensitive_file_names());
            let config = config_cache.remove(&key).flatten().filter(|config| {
                config.config_name() == tspath::get_normalized_absolute_path(config_path, &host.cwd)
            });
            Mutex::new(config)
        })
        .collect();
    drop(config_cache);
    let (workers, order, per_program) = schedule_programs(&programs);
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
                            per_program[index],
                            &mut output,
                            &fs,
                            host,
                            &shared,
                            &file_configs,
                            &mut program_timings,
                            &mut dropped,
                            provider,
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
    if !unmatched.is_empty() {
        let _scope = request_region.enter();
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
            unmatched.clone(),
            Vec::new(),
            tspath::ComparePathsOptions {
                current_directory: cwd.into(),
                use_case_sensitive_file_names: fs.use_case_sensitive_file_names(),
            },
        );
        let unmatched_concurrency = ProgramConcurrency {
            checkers: rayon_num_threads().map(|n| n as i64),
            multi_program: false,
            min_parallel_round_files: 2,
        };
        let program = create_program(
            config,
            fs,
            cwd,
            cwd,
            false,
            unmatched_concurrency,
            Arc::clone(&regions.loaders),
            &shared,
        );
        run_program(
            program.program,
            &unmatched,
            payload,
            options,
            writer,
            &file_configs,
            &mut timings,
            provider,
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
const MAX_PROGRAM_THREADS: usize = 32;

#[derive(Clone, Copy)]
struct ProgramConcurrency {
    checkers: Option<i64>,
    /// Set in multi-program requests, where a program held to one checker also loads and binds on one thread.
    multi_program: bool,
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
        let single_threaded = if self.multi_program && checkers.is_some_and(|n| n <= 1) {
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
) -> (usize, Vec<usize>, Vec<ProgramConcurrency>) {
    let explicit = rayon_num_threads();
    if programs.len() <= 1 {
        let concurrency = ProgramConcurrency {
            checkers: explicit.map(|n| n as i64),
            multi_program: false,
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
        .map(|(_, files)| {
            if budget <= 1 {
                return ProgramConcurrency {
                    checkers: Some(1),
                    multi_program: true,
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

/// Lints one tsconfig program into `writer`: its config errors, or its files.
#[expect(clippy::too_many_arguments, reason = "the request state each program reads")]
fn lint_program(
    config_path: &str,
    discovered: Option<ParsedCommandLine>,
    files: &[(String, bool)],
    payload: &Payload,
    options: Options,
    concurrency: ProgramConcurrency,
    writer: &mut dyn Write,
    fs: &Arc<dyn FS>,
    host: &ConfigHost,
    shared: &Arc<Shared>,
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
    timings: &mut BTreeMap<String, (u64, u64)>,
    unmatched: &mut Vec<String>,
    provider: &dyn RuleProvider,
) -> Result<(), String> {
    // Dropped after the program: nothing that outlives a program points into its loader regions.
    let regions = RequestRegions::default();
    let (config, diagnostics) = discovered.map_or_else(
        || {
            tsrs_tsoptions::get_parsed_command_line_of_config_file(
                config_path,
                host.existing_options.as_ref(),
                None,
                host,
                Some(&*host.shared),
            )
        },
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
    let config = config.ok_or_else(|| format!("couldn't read tsconfig at {config_path}"))?;
    if !config.errors.is_empty() && !options.suppress_program_diagnostics {
        push_candidates(unmatched);
        if has_direct_files {
            for diagnostic in &config.errors {
                report_config_error(*diagnostic, config_path, false, writer)?;
            }
        }
        return Ok(());
    }
    let program = create_program(
        config,
        Arc::clone(fs),
        &tspath::get_directory_path(config_path),
        &host.cwd,
        true,
        concurrency,
        Arc::clone(&regions.loaders),
        shared,
    );
    let program_ref = program.program;
    let mut program_files = Vec::with_capacity(files.len());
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
    let diagnostics = program_ref.get_program_diagnostics();
    if !diagnostics.is_empty() && !options.suppress_program_diagnostics {
        for diagnostic in diagnostics {
            report_config_error(diagnostic, config_path, true, writer)?;
        }
        return Ok(());
    }
    run_program(
        program_ref,
        &program_files,
        payload,
        options,
        writer,
        file_configs,
        timings,
        provider,
    )
}

#[expect(clippy::too_many_arguments, reason = "program construction parameters")]
fn create_program(
    mut config: ParsedCommandLine,
    fs: Arc<dyn FS>,
    cwd: &str,
    request_cwd: &str,
    references: bool,
    concurrency: ProgramConcurrency,
    loader_regions: Arc<tsrs_compiler::ProgramRegions>,
    shared: &Arc<Shared>,
) -> ProgramOwner {
    let (checkers, single_threaded) =
        concurrency.resolve(config.compiler_options().unwrap().checkers);
    if let Some(checkers) = checkers {
        config.parsed_config.compiler_options = Some(P::new(CompilerOptions {
            checkers: Some(checkers),
            ..(*config.compiler_options().unwrap()).clone()
        }));
    }
    let config = P::new(config);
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
    // Built here, not lazily inside a shared file's region.
    config.file_names_by_path();
    let mut host = Host { host, shared: Arc::clone(shared), config, content_mapper_project: None };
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
    let mut options = ProgramOptions::new(config, host);
    options.single_threaded = single_threaded;
    options.min_parallel_round_files = concurrency.min_parallel_round_files;
    options.use_source_of_project_reference = references;
    options.regions = Some(loader_regions);
    options.leaf_files = tsrs_compiler::fileregions::enabled_mode();
    // The checkers' memory goes back with the program (`free_unshared_program`), before the next program's is built.
    options.checker_regions = true;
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
    ProgramOwner { program, _content_mappers: content_mappers }
}

/// The threads a request may run at once: `RAYON_NUM_THREADS`, or the available cores.
pub(crate) fn thread_budget() -> usize {
    rayon_num_threads()
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, std::num::NonZero::get))
}

/// `RAYON_NUM_THREADS` (oxlint's thread count), when set to a positive integer.
fn rayon_num_threads() -> Option<usize> {
    std::env::var("RAYON_NUM_THREADS").ok().and_then(|value| value.parse().ok()).filter(|&n| n > 0)
}

// Lints the files on the program's checker pool: one thread per checker, each over the files the pool assigned to
// it (by import-graph locality under the fast preset), so a checker resolves the types of its own corner of the
// program instead of nearly all of it. Output keeps the order of `files`.
#[expect(clippy::too_many_arguments, reason = "program execution state")]
fn run_program(
    program: &'static Program,
    files: &[String],
    payload: &Payload,
    options: Options,
    writer: &mut dyn Write,
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
    timings: &mut BTreeMap<String, (u64, u64)>,
    provider: &dyn RuleProvider,
) -> Result<(), String> {
    program.bind_source_files();
    let mut work = Vec::with_capacity(files.len());
    for name in files {
        let file = program
            .get_source_file(name)
            .ok_or_else(|| format!("Expected file '{name}' to be in program"))?;
        let configured = file_configs.get(name).copied().unwrap_or_default();
        if payload.report_syntactic || payload.report_semantic || !configured.is_empty() {
            work.push((file, configured));
        }
    }
    if work.is_empty() {
        return Ok(());
    }
    let lint_files: Vec<P<SourceFile>> = work.iter().map(|&(file, _)| file).collect();
    let outputs: Vec<Mutex<Vec<u8>>> = work.iter().map(|_| Mutex::new(Vec::new())).collect();
    let semantic: Vec<Mutex<Vec<P<TsDiagnostic>>>> =
        work.iter().map(|_| Mutex::new(Vec::new())).collect();
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let pool_timings: Mutex<BTreeMap<String, (u64, u64)>> = Mutex::new(BTreeMap::new());
    let for_each_file = |visit: &FileVisitor| -> Result<(), String> {
        let pooled = program.for_each_checker_group(
            &Context::default(),
            &lint_files,
            |checker, index, file| {
                let mut output = Vec::new();
                let mut file_timings = BTreeMap::new();
                if let Err(error) = visit(checker, index, file, &mut output, &mut file_timings) {
                    errors.lock().unwrap().push(error);
                }
                outputs[index].lock().unwrap().extend(output);
                if options.debug_timings {
                    merge_timings(&mut pool_timings.lock().unwrap(), file_timings);
                }
            },
        );
        if pooled { Ok(()) } else { Err("the program has no checker pool".into()) }
    };
    let declarations = payload.report_semantic && program.options().get_emit_declarations();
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
    // Every file is type-checked before any rule runs: a rule's type query could otherwise hit an error before the
    // checking `tsrs --noEmit` does, and record it without a location (a global diagnostic) instead.
    for_each_file(&|checker, index, file, output, _| {
        let context = Context::default();
        if payload.report_syntactic {
            for diagnostic in program.get_syntactic_diagnostics(&context, Some(file)) {
                report_type_error(diagnostic, file, output)?;
            }
        }
        if payload.report_semantic {
            let diagnostics =
                program.get_semantic_diagnostics_with_checker(&context, checker, file);
            if declarations {
                *semantic[index].lock().unwrap() = diagnostics;
            } else {
                report_type_errors(&diagnostics, file, output)?;
            }
        }
        Ok(())
    })?;
    // As in tsgolint, declaration diagnostics are collected once every listed file is checked.
    if declarations {
        for_each_file(&|checker, index, file, output, _| {
            let mut diagnostics = std::mem::take(&mut *semantic[index].lock().unwrap());
            diagnostics.extend(program.get_declaration_diagnostics_with_checker(
                &Context::default(),
                checker,
                file,
            ));
            report_type_errors(&diagnostics, file, output)
        })?;
    }
    let mut global_output = Vec::new();
    if payload.report_semantic {
        let config_file_path = &program.options().config_file_path;
        for diagnostic in program.get_global_diagnostics(&Context::default()) {
            report_global_error(diagnostic, config_file_path, &mut global_output)?;
        }
    }
    for_each_file(&|checker, index, file, output, file_timings| {
        let configured = work[index].1;
        // Rules see a content-mapped file's virtual text, whose ranges and fixes do not apply to the file on disk.
        // oxlint does not send such files.
        let leaf = file.is_check_leaf();
        if !(configured.is_empty() || file.is_content_mapped()) {
            // This checker reads the leaf until its rules are done, as the one that checks it does.
            checker.set_readable_leaf(leaf.then_some(file));
            let linted =
                lint_file(program, file, configured, options, checker, file_timings, provider);
            checker.set_readable_leaf(None);
            for diagnostic in linted? {
                emit(&diagnostic, output)?;
            }
        }
        if leaf && visits.get(&file) == Some(&1) {
            tsrs_compiler::fileregions::free(program, file);
        }
        Ok(())
    })?;
    if free_leaves {
        tsrs_compiler::fileregions::pass_done();
    }
    if let Some(error) = errors.into_inner().unwrap().into_iter().next() {
        return Err(error);
    }
    for output in outputs {
        writer.write_all(&output.into_inner().unwrap()).map_err(|error| error.to_string())?;
    }
    writer.write_all(&global_output).map_err(|error| error.to_string())?;
    merge_timings(timings, pool_timings.into_inner().unwrap());
    Ok(())
}

type FileVisitor<'a> = dyn Fn(
        &mut tsrs_checker::Checker,
        usize,
        P<SourceFile>,
        &mut Vec<u8>,
        &mut BTreeMap<String, (u64, u64)>,
    ) -> Result<(), String>
    + Sync
    + 'a;

fn merge_timings(into: &mut BTreeMap<String, (u64, u64)>, from: BTreeMap<String, (u64, u64)>) {
    for (name, (duration, calls)) in from {
        let entry = into.entry(name).or_default();
        entry.0 = entry.0.saturating_add(duration);
        entry.1 += calls;
    }
}

fn lint_file(
    program: &'static Program,
    file: P<SourceFile>,
    configured: &[ConfiguredRule],
    options: Options,
    checker: &mut tsrs_checker::Checker,
    timings: &mut BTreeMap<String, (u64, u64)>,
    provider: &dyn RuleProvider,
) -> Result<Vec<Diagnostic>, String> {
    let mut diagnostics = Vec::new();
    let mut rules = Vec::with_capacity(configured.len());
    for config in configured {
        let start = options.debug_timings.then(Instant::now);
        let mut rule = if config.name.contains('/') {
            provider.create_rule(config)?
        } else {
            crate::registry::create_rule(config)?
        };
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
    if rules.iter().any(|(_, rule)| rule.wants_visit()) {
        let mut listeners = FxHashMap::default();
        visit_lint_nodes(file, &mut |listener, node| {
            let active: &mut Vec<usize> = listeners.entry(listener).or_insert_with(|| {
                rules
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (_, rule))| {
                        (rule.wants_visit() && rule.listens_to(listener)).then_some(index)
                    })
                    .collect()
            });
            for &index in active.iter() {
                let (name, rule) = &mut rules[index];
                let start = options.debug_timings.then(Instant::now);
                let mut context = RuleContext {
                    source_file: file,
                    program,
                    checker,
                    rule_name: name,
                    options,
                    diagnostics: &mut diagnostics,
                };
                rule.visit(listener, node, &mut context);
                if let Some(start) = start {
                    let entry = timings.entry((*name).into()).or_default();
                    entry.0 = entry.0.saturating_add(
                        u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
                    );
                    entry.1 += 1;
                }
            }
        });
    }
    for (name, rule) in &mut rules {
        let start = options.debug_timings.then(Instant::now);
        rule.finalize(&mut RuleContext {
            source_file: file,
            program,
            checker,
            rule_name: name,
            options,
            diagnostics: &mut diagnostics,
        });
        if let Some(start) = start {
            let entry = timings.entry((*name).into()).or_default();
            entry.0 = entry
                .0
                .saturating_add(u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX));
        }
    }
    Ok(diagnostics)
}

// Oxlint shows every type-check diagnostic as an error, so suggestions (which compiler plugins such as Effect's
// language service add, and which do not fail their `tsc`) stay out. Messages stay in.
fn is_suggestion(diagnostic: P<TsDiagnostic>) -> bool {
    diagnostic.category() == tsrs_diagnostics::Category::Suggestion
}

fn report_type_errors(
    diagnostics: &[P<TsDiagnostic>],
    file: P<SourceFile>,
    writer: &mut dyn Write,
) -> Result<(), String> {
    for diagnostic in tsrs_compiler::sort_and_deduplicate_diagnostics(diagnostics) {
        report_type_error(diagnostic, file, writer)?;
    }
    Ok(())
}

fn report_type_error(
    diagnostic: P<TsDiagnostic>,
    file: P<SourceFile>,
    writer: &mut dyn Write,
) -> Result<(), String> {
    if diagnostic.file().is_none_or(|f| f.file_name() != file.file_name())
        || is_suggestion(diagnostic)
    {
        return Ok(());
    }
    emit(
        &Diagnostic {
            range: original_range(diagnostic, file),
            message: RuleMessage {
                id: diagnostic_id(diagnostic),
                description: message_text(diagnostic)?,
                help: String::new(),
            },
            file_path: Some(file.file_name().into()),
            category: Some(diagnostic.category().name().to_owned()),
            ..Default::default()
        },
        writer,
    )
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
// writer does, it is reported at the original range, or on the whole file when it lies in synthesized code. A
// mapper's own diagnostics (they have a source) already carry original ranges.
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

/// Prefer a root, then an extension-shadowed file, then a declaration resolved through
/// `compilerOptions.types`. A true second field means `lint_program` must confirm that
/// the program actually contains the file before using its options.
fn find_tsconfig_match(
    file: &str,
    host: &ConfigHost,
    configs: &mut FxHashMap<tspath::Path, Option<ParsedCommandLine>>,
) -> Option<(String, bool)> {
    let mut next = compute_config_file_name(file, false, host);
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
                let (config, diagnostics) = tsrs_tsoptions::get_parsed_command_line_of_config_file(
                    &path,
                    host.existing_options.as_ref(),
                    None,
                    host,
                    Some(&*host.shared),
                );
                if !diagnostics.is_empty() {
                    return None;
                }
                config.filter(|config| {
                    config.config_file.is_none_or(|file| file.source_file.diagnostics().is_empty())
                })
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
        next = compute_config_file_name(&config_path, true, host);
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
