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
        self.host.get_content_mapped_source_files(parse_options, mapper)
    }
    fn content_mapper_project(&self) -> Option<Arc<dyn contentmapper::Project>> {
        self.host.content_mapper_project()
    }
    fn get_resolved_project_reference(
        &self,
        file_name: &str,
        path: tspath::Path,
    ) -> Option<P<ParsedCommandLine>> {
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
    run_in_region(payload, options, cwd, writer, fs, &host, &regions, &region)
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
    project: Option<Arc<dyn contentmapper::Project>>,
}

impl ContentMappers {
    // The CLI's `new_content_mapper_host` and `get_content_mapper_project` (tsc.go:394), without a host for a
    // program that has no mappers.
    fn open(config: P<ParsedCommandLine>) -> Option<Self> {
        let options = config.compiler_options()?;
        // References into the command line's own list: the host keys the project by their addresses.
        let config: &'static ParsedCommandLine = config.get();
        if !options.run_external_code.is_true() || config.content_mappers().is_empty() {
            return None;
        }
        let host = contentmapper::new_host_with_options(
            &tsrs_core::context::Context::background(),
            Arc::new(contentmapper::ProcessSpawner),
            Locale(options.locale.clone()),
            contentmapper::HostOptions::default(),
        );
        let project = host.project(contentmapper::ProjectSpec {
            config_file_name: config.config_name().to_string(),
            mappers: config.content_mappers().iter().collect(),
            compiler_options: Some(options),
        });
        Some(Self { host, project })
    }
}

impl Drop for ContentMappers {
    fn drop(&mut self) {
        if let Some(project) = &self.project {
            let _ = project.close();
        }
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
    for rules in file_configs.values() {
        for rule in *rules {
            crate::registry::require_implemented(&rule.name)?;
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
                None if has_script_extension(path) => unmatched.push(path.clone()),
                // A file in a foreign format (such as `.vue`) that no tsconfig includes has no content mapper to
                // transform it: the inferred program would parse it as TypeScript, so it is not linted.
                None => {}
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
    let mut content_mappers_disabled = false;
    let diagnostics = without_run_external_code_error(diagnostics, &mut content_mappers_disabled);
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
    config.errors = without_run_external_code_error(
        std::mem::take(&mut config.errors),
        &mut content_mappers_disabled,
    );
    if content_mappers_disabled && payload.report_notices {
        report_content_mappers_disabled(config_path, &config, writer)?;
    }
    let disabled_extensions =
        if content_mappers_disabled { content_mapper_extensions(&config) } else { Vec::new() };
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
    let diagnostics = without_unmapped_file_errors(
        without_run_external_code_error(program_ref.get_program_diagnostics(), &mut false),
        &disabled_extensions,
    );
    if !diagnostics.is_empty() && !options.suppress_program_diagnostics {
        for diagnostic in diagnostics {
            report_config_error(diagnostic, config_path, true, writer)?;
        }
        return Ok(());
    }
    run_program(program_ref, &program_files, payload, options, writer, file_configs, timings)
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
    let content_mappers = ContentMappers::open(config);
    let package_json_cache = shared.package_json_cache(request_cwd, &*fs);
    // As in the CLI, `TSRS_LIB_PATH` overrides where the default libraries are read from.
    let host = tsrs_compiler::new_compiler_host(
        cwd,
        fs,
        &bundled::default_lib_path(),
        Some(Arc::clone(shared) as Arc<dyn ExtendedConfigCache + Send>),
        None,
        content_mappers.as_ref().and_then(|mappers| mappers.project.clone()),
    );
    // Built here, not lazily inside a shared file's region.
    config.file_names_by_path();
    let host = Arc::new(Host { host, shared: Arc::clone(shared), config });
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
    let outputs: Vec<Mutex<Vec<u8>>> = work.iter().map(|_| Mutex::new(Vec::new())).collect();
    let mapped_reports: Vec<Mutex<Vec<Diagnostic>>> =
        work.iter().map(|_| Mutex::new(Vec::new())).collect();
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
    // The type errors of a content-mapped file that have no location in the original file, kept until the file's last
    // type-check pass.
    let unmapped: Vec<Mutex<Vec<P<TsDiagnostic>>>> =
        work.iter().map(|_| Mutex::new(Vec::new())).collect();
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
        let mut unmapped_errors = Vec::new();
        // The error of a failed transform is a syntactic diagnostic of its empty placeholder. It is reported for each
        // request, because the file is not checked or linted.
        let failed_transform = file.is_content_mapper_failure_stub();
        if payload.report_syntactic || failed_transform {
            for diagnostic in program.get_syntactic_diagnostics(&context, Some(file)) {
                report_type_error(diagnostic, file, output, &mut unmapped_errors)?;
            }
        }
        if payload.report_semantic {
            let diagnostics =
                program.get_semantic_diagnostics_with_checker(&context, checker, file);
            if declarations {
                *semantic[index].lock().unwrap() = diagnostics;
            } else {
                report_type_errors(&diagnostics, file, output, &mut unmapped_errors)?;
            }
        }
        if declarations {
            *unmapped[index].lock().unwrap() = unmapped_errors;
            Ok(())
        } else {
            report_unmapped_type_errors(file, &unmapped_errors, output)
        }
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
            let mut unmapped_errors = std::mem::take(&mut *unmapped[index].lock().unwrap());
            report_type_errors(&diagnostics, file, output, &mut unmapped_errors)?;
            report_unmapped_type_errors(file, &unmapped_errors, output)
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
        let leaf = file.is_check_leaf();
        let mut mapped = Vec::new();
        // This checker reads the leaf until its rules are done, as the one that checks it does.
        checker.set_readable_leaf(leaf.then_some(file));
        let linted = lint_one(
            program,
            file,
            work[index].1,
            options,
            checker,
            output,
            &mut mapped,
            file_timings,
        );
        checker.set_readable_leaf(None);
        linted?;
        if !mapped.is_empty() {
            *mapped_reports[index].lock().unwrap() = mapped;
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
    let debug_mapping =
        std::env::var("TSRS_LINT_DEBUG_MAPPING").is_ok_and(|v| !v.is_empty() && v != "0");
    // A mapper can copy one piece of the user's text to two places, such as the read and the write of a Vue `v-model`
    // value, or across outputs of one file. A rule then reports each copy, and both reports move to the same original
    // range. A moved report has no fixes or suggestions, so equal reports look the same to the user, and only the
    // first is kept across the outputs of one original file, as the compiler keeps one of two equal type errors
    // (`sort_and_deduplicate_diagnostics`).
    let mut emitted = FxHashSet::default();
    for (index, (output, mapped)) in outputs.into_iter().zip(mapped_reports).enumerate() {
        writer.write_all(&output.into_inner().unwrap()).map_err(|error| error.to_string())?;
        if !work[index].0.is_content_mapper_supplemental() {
            emitted.clear();
        }
        for diagnostic in mapped.into_inner().unwrap() {
            if emitted.contains(&diagnostic) {
                if debug_mapping {
                    eprintln!("tsrs-lint mapping: dropped a duplicate of an earlier report");
                }
                continue;
            }
            emit(&diagnostic, writer)?;
            emitted.insert(diagnostic);
        }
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

/// Runs the configured rules on one file. Rules see a content-mapped file's virtual text: a report is kept only when
/// both its start and its end map into the original file, so reports on code that only the mapper wrote are dropped.
#[expect(clippy::too_many_arguments, reason = "per-file lint state")]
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

/// Without `--runExternalCode`, TypeScript drops the `contentMappers` of a tsconfig and reports TS18068. The program
/// without the mappers is the program that oxlint lints when it does not run external code, so this error does not
/// stop the program. oxlint shows a notice instead (`report_content_mappers_disabled`).
fn without_run_external_code_error(
    diagnostics: Vec<P<TsDiagnostic>>,
    found: &mut bool,
) -> Vec<P<TsDiagnostic>> {
    let code = tsrs_diagnostics::CONTENT_MAPPERS_REQUIRE_THE_RUN_EXTERNAL_CODE_COMMAND_LINE_FLAG_TO_BE_ENABLED
        .code();
    let before = diagnostics.len();
    let diagnostics: Vec<_> = diagnostics.into_iter().filter(|d| d.code() != code).collect();
    *found |= diagnostics.len() != before;
    diagnostics
}

/// Without its content mappers, the compiler reports TS6054 (unsupported extension) for each file of a mapper extension
/// that `files` lists. Such a file is skipped, as a file of that extension that `include` matches, and the rest of the
/// program is linted.
fn without_unmapped_file_errors(
    diagnostics: Vec<P<TsDiagnostic>>,
    extensions: &[String],
) -> Vec<P<TsDiagnostic>> {
    if extensions.is_empty() {
        return diagnostics;
    }
    let code =
        tsrs_diagnostics::FILE_0_HAS_AN_UNSUPPORTED_EXTENSION_THE_ONLY_SUPPORTED_EXTENSIONS_ARE_1
            .code();
    diagnostics
        .into_iter()
        .filter(|diagnostic| {
            diagnostic.code() != code
                || !diagnostic.message_args().first().is_some_and(|file| {
                    extensions.iter().any(|extension| file.ends_with(extension.as_str()))
                })
        })
        .collect()
}

/// The file extensions of the content mappers that a tsconfig lists, in order, without duplicates.
fn content_mapper_extensions(config: &ParsedCommandLine) -> Vec<String> {
    let mut extensions = Vec::new();
    if let Some(mappers) = config.raw.as_object().and_then(|raw| raw.get("contentMappers"))
        && let Some(mappers) = mappers.as_array()
    {
        for mapper in mappers {
            if let Some(list) = mapper
                .as_object()
                .and_then(|mapper| mapper.get("extensions"))
                .and_then(|list| list.as_array())
            {
                for extension in list {
                    if let Some(extension) = extension.as_str()
                        && !extensions.iter().any(|e| e == extension)
                    {
                        extensions.push(extension.to_owned());
                    }
                }
            }
        }
    }
    extensions
}

fn report_content_mappers_disabled(
    config_path: &str,
    config: &ParsedCommandLine,
    writer: &mut dyn Write,
) -> Result<(), String> {
    let extensions = content_mapper_extensions(config);
    protocol::write_message(
        writer,
        MessageType::Notice,
        &protocol::object([
            ("id", Value::String("content-mappers-require-run-external-code".into())),
            ("tsconfig", Value::String(config_path.into())),
            ("extensions", Value::Array(extensions.into_iter().map(Value::String).collect())),
        ]),
    )
    .map_err(|e| e.to_string())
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

/// The original range that a rule report on the virtual `range` moves to (`to_original_file`). Rules ask this through
/// `RuleContext::original_range`. Public for the integration tests.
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

/// Whether a content mapper wrote all of the text in the virtual `range`.
///
/// This is true if the range is not empty, no verbatim segment overlaps it, and it contains no whole atom or alias
/// segment that is attributed to original text. A verbatim segment is a copy of the original text. A whole atom or
/// alias in the range is the user's token in another spelling, such as `vMyDir` for `v-my-dir` or `=>` for `=&gt;`.
/// Text in a gap between the segments has no original text. Text inside a larger atom or alias is part of code that the
/// mapper wrote around the user's text, such as the `return (` of an event handler wrapper that the Vue mapper
/// attributes to the tag name. An atom with an empty original range is code that the mapper wrote at one point, such as
/// the `export default` of a component.
///
/// The test is half-open, unlike `segments_at`: a segment that ends where the range starts, or that starts where the
/// range ends, does not overlap it, and an empty segment overlaps nothing. So the `throw undefined` that a mapper
/// writes between `{` and `;` is mapper-written, although both of its ends map into the original file.
///
/// Rules ask this through `RuleContext::is_mapper_written` for the syntax that their verdict depends on. Public for
/// the integration tests.
pub fn is_mapper_written(segments: &[Segment], range: Range) -> bool {
    // The compiler accepts only sorted segments that do not overlap, so they are also sorted by their ends.
    range.end > range.pos
        && !segments[segments.partition_point(|s| s.virtual_end <= range.pos)..]
            .iter()
            .take_while(|s| s.virtual_start < range.end)
            .any(|s| {
                s.virtual_end > s.virtual_start
                    && (s.kind == SegmentKind::VERBATIM
                        || (s.original_end > s.original_start && contains(range, s)))
            })
}

/// Whether all of the text in the virtual `range` is a verbatim copy of one piece of the original text.
///
/// This is true if the range is not empty, and verbatim segments cover each byte of it without a gap, in the virtual
/// text and in the original text. An atom or an alias is not a copy, even when it maps to original text: it is a token
/// that the mapper wrote in place of the user's text, such as the `['default']` that the Vue mapper writes for
/// `<slot />` and maps to the tag, or the `value` of the `.value` that it adds to a ref and maps to the name of the ref.
///
/// Rules ask this through `RuleContext::is_original_text` for a token whose spelling their verdict depends on. Public
/// for the integration tests.
pub fn is_original_text(segments: &[Segment], range: Range) -> bool {
    let mut covered = range.pos;
    let mut original_end = None;
    // The compiler accepts only sorted segments that do not overlap, so they are also sorted by their ends.
    for segment in &segments[segments.partition_point(|s| s.virtual_end <= range.pos)..] {
        if segment.virtual_start > covered {
            break;
        }
        if segment.virtual_end == segment.virtual_start {
            continue;
        }
        let original_pos = segment.original_start + (covered - segment.virtual_start);
        if segment.kind != SegmentKind::VERBATIM
            || original_end.is_some_and(|end| end != original_pos)
        {
            break;
        }
        original_end = Some(segment.original_end);
        covered = segment.virtual_end;
        if covered >= range.end {
            return range.end > range.pos;
        }
    }
    false
}

/// The original range of the user's text in the virtual `range`, if that text is one piece of the original text.
///
/// For `note.value.visibility`, which `@vue/content-mapper` 4.0.0-alpha.5 writes for `note.visibility` with
/// `note.value` as one atom for `note`, the result is the range of `note.visibility`. For `__VLS_ctx.k`, it is `k`.
///
/// The piece starts as the original text that the verbatim parts of the range copy. Empty segments do not count. An
/// atom or alias with virtual text and original text joins the piece if `starts_with_original` is true for it, and if,
/// in both texts:
///
/// - it fills a gap between two verbatim parts, alone or with the atoms next to it, or
/// - all of its virtual text is in the range, and it is next to the piece.
///
/// `None` if the range has no verbatim text, or if:
///
/// - the verbatim parts and the atoms that fill the gaps between them are not one piece of the original text,
/// - an atom or alias that would join fails `starts_with_original`, so the user's text there is not known, or
/// - another atom or alias maps to original text that starts after the start of the piece and ends after its end, so
///   the user's text goes on in text that the mapper rewrote.
///
/// Rules ask this through `RuleContext::message_text`. Public for the integration tests.
pub fn verbatim_original_range(
    segments: &[Segment],
    range: Range,
    starts_with_original: impl Fn(&Segment) -> bool,
) -> Option<Range> {
    if range.end <= range.pos {
        return None;
    }
    // The compiler accepts only sorted segments that do not overlap, so they are also sorted by their ends.
    let overlapping = &segments[segments.partition_point(|s| s.virtual_end <= range.pos)
        ..segments.partition_point(|s| s.virtual_start < range.end)];
    // An empty atom or alias, such as a navigation anchor, does not count.
    let is_atom = |s: &Segment| {
        s.kind != SegmentKind::VERBATIM
            && s.virtual_end > s.virtual_start
            && s.original_end > s.original_start
    };
    // The piece in the virtual text and in the original text.
    let mut piece: Option<(Range, Range)> = None;
    // The index in `overlapping` after the last verbatim part of the piece.
    let mut after_piece = 0;
    for (index, segment) in overlapping.iter().enumerate() {
        if segment.kind != SegmentKind::VERBATIM || segment.virtual_end == segment.virtual_start {
            continue;
        }
        let virtual_pos = segment.virtual_start.max(range.pos);
        let virtual_end = segment.virtual_end.min(range.end);
        let pos = segment.original_start + (virtual_pos - segment.virtual_start);
        let end = segment.original_start + (virtual_end - segment.virtual_start);
        match &mut piece {
            None => {
                piece = Some((Range { pos: virtual_pos, end: virtual_end }, Range { pos, end }));
            }
            Some((in_virtual, original)) => {
                if original.end != pos {
                    // The atoms between the piece and this part must fill the gap in both texts.
                    let mut at = (in_virtual.end, original.end);
                    for atom in overlapping[after_piece..index]
                        .iter()
                        .filter(|s| s.virtual_end > s.virtual_start)
                    {
                        if !is_atom(atom)
                            || (atom.virtual_start, atom.original_start) != at
                            || !starts_with_original(atom)
                        {
                            return None;
                        }
                        at = (atom.virtual_end, atom.original_end);
                    }
                    if at != (virtual_pos, pos) {
                        return None;
                    }
                }
                in_virtual.end = virtual_end;
                original.end = end;
            }
        }
        after_piece = index + 1;
    }
    let (mut in_virtual, mut original) = piece?;
    let atoms = || overlapping.iter().filter(|s| is_atom(s));
    // The nearest atom first, so that two atoms in a row can both join.
    for segment in atoms().rev() {
        if segment.virtual_end == in_virtual.pos
            && segment.original_end == original.pos
            && contains(range, segment)
        {
            if !starts_with_original(segment) {
                return None;
            }
            in_virtual.pos = segment.virtual_start;
            original.pos = segment.original_start;
        }
    }
    for segment in atoms() {
        if segment.virtual_start == in_virtual.end
            && segment.original_start == original.end
            && contains(range, segment)
        {
            if !starts_with_original(segment) {
                return None;
            }
            in_virtual.end = segment.virtual_end;
            original.end = segment.original_end;
        }
    }
    // If another atom maps to original text that starts after the start of the piece and ends after its end, the
    // user's text goes on in text that the mapper rewrote. Wrappers, such as `__VLS_unwrap(`, map to text in front of
    // the piece, around it, or in it, so they pass.
    atoms()
        .all(|s| s.original_start <= original.pos || s.original_end <= original.end)
        .then_some(original)
}

/// Whether the virtual text of `segment` in `text` starts with its original text in `original_text`.
///
/// It is true for the `note.value` that `@vue/content-mapper` 4.0.0-alpha.5 writes for `note`. It is false if a range
/// of the segment is out of bounds or splits a character. `RuleContext::message_text` gives this to
/// `verbatim_original_range`. Public for the integration tests.
pub fn starts_with_original_text(segment: &Segment, text: &str, original_text: &str) -> bool {
    let in_virtual = text.get(segment.virtual_start as usize..segment.virtual_end as usize);
    let original =
        original_text.get(segment.original_start as usize..segment.original_end as usize);
    in_virtual.zip(original).is_some_and(|(in_virtual, original)| in_virtual.starts_with(original))
}

/// Whether all of the virtual range of `segment` is in `range`.
fn contains(range: Range, segment: &Segment) -> bool {
    range.pos <= segment.virtual_start && segment.virtual_end <= range.end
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

fn lint_file(
    program: &'static Program,
    file: P<SourceFile>,
    configured: &[ConfiguredRule],
    options: Options,
    checker: &mut tsrs_checker::Checker,
    timings: &mut BTreeMap<String, (u64, u64)>,
) -> Result<Vec<Diagnostic>, String> {
    let mut diagnostics = Vec::new();
    let mut rules = Vec::with_capacity(configured.len());
    // For `RuleContext::is_mapper_written`. `None` for a file that no content mapper produced.
    let segments = file.span_map().map(|span_map| span_map.segments());
    let segments = segments.as_deref();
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
            segments,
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
            let (name, rule) = &mut rules[index];
            let start = options.debug_timings.then(Instant::now);
            let mut context = RuleContext {
                source_file: file,
                program,
                checker,
                rule_name: name,
                options,
                diagnostics: &mut diagnostics,
                segments,
            };
            rule.visit(listener, node, &mut context);
            if let Some(start) = start {
                let entry = timings.entry((*name).into()).or_default();
                entry.0 = entry
                    .0
                    .saturating_add(u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX));
                entry.1 += 1;
            }
        }
    });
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
                id: format!("TS{}", diagnostic.code()),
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
        RuleMessage { id: format!("TS{}", first.code()), description: message_text(first)?, help }
    } else {
        for &diagnostic in unmapped {
            let _ = write!(
                help,
                "\nTS{}: {}\n  Generated code: `{}`",
                diagnostic.code(),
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
                id: format!("TS{}", diagnostic.code()),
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
                if !without_run_external_code_error(diagnostics, &mut false).is_empty() {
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
