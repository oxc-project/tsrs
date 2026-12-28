use std::sync::{Arc, Mutex, OnceLock};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{
    self as ast, ContentMapperSourceFileInfo, Diagnostic, DiagnosticExt, FileReference, Kind, Node,
    NodeFactory, NodeFlags, SourceFile, SourceFileMetaData, SourceFileParseOptions, TokenFlags,
    new_compiler_diagnostic, new_diagnostic,
};
use tsrs_contentmapper::{
    self as contentmapper, DiagnosticDirectiveErrorKind, InitializeErrorKind, Mapper,
    ProjectErrorKind, TransformErrorKind,
};
use tsrs_core::context::ContextError;
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{
    CompilerOptions, ModuleKind, ModuleResolutionKind, P, ResolutionMode, ScriptKind, TextRange,
    alloc_str,
};
use tsrs_diagnostics::{self as diagnostics, Message};
use tsrs_module::{
    self as module, DiagAndArgs, ModeAwareCache, ModeAwareCacheKey, ResolvedModule,
    ResolvedTypeReferenceDirective, Resolver,
};
use tsrs_spanmap::MappingErrorKind;
use tsrs_tsoptions as tsoptions;

use crate::checkerpool::Context;
use crate::file_include::{
    AutomaticTypeDirectiveFileData, FileIncludeKind, FileIncludeReason, ReferenceKind,
    SyntheticImportKind,
};
use crate::filesparser::{FilesParser, PackageSource, ParseTask, ResolvedRef, TaskId};
use crate::host::CompilerHost;
use crate::includeprocessor::FileIncludeData;
use crate::processing_diagnostic::{IncludeExplainingDiagnostic, ProcessingDiagnostic};
use crate::program::{ProgramConfig, ProgramOptions};
use crate::projectreferencefilemapper::{
    ProjectReferenceFileMapper, ProjectReferenceFileMapperBuilder, loader_resolution_host,
};
use crate::projectreferenceparser::ProjectReferenceParser;

// maxContentMapperFailures is the number of transform failures a single content mapper may accumulate
// before it is disabled for the rest of the program.
// fileloader.go:34
const MAX_CONTENT_MAPPER_FAILURES: usize = 5;

pub(crate) struct LibResolution<'db> {
    pub(crate) library_name: String,
    pub(crate) resolution: Option<P<'db, ResolvedModule<'db>>>,
    pub(crate) trace: Vec<DiagAndArgs>,
}

pub struct LibFile {
    pub name: String,
    pub(crate) path: String,
    pub replaced: bool,
}

pub(crate) struct SourceFileFromReferenceDiagnostic {
    message: &'static Message,
    args: Vec<String>,
}

pub(crate) struct FileLoader<'db> {
    pub db: crate::ProgramDb<'db>,
    pub(crate) opts: ProgramConfig<'db>,
    pub(crate) host: std::sync::Arc<dyn CompilerHost<'db> + 'db>,
    resolver: Box<dyn Resolver<'db> + 'db>,
    default_library_path: String,
    pub(crate) compare_paths_options: ComparePathsOptions,
    pub(crate) supported_extensions: Vec<Vec<String>>,
    supported_extensions_with_json_if_resolve_json_module: Vec<Vec<String>>,

    pub(crate) files_parser: FilesParser<'db>,
    pub(crate) root_tasks: Vec<TaskId>,
    pub(crate) tasks: Vec<ParseTask<'db>>,

    pub(crate) total_file_count: usize,
    pub(crate) lib_file_count: usize,

    factory: NodeFactory<'db>,

    pub(crate) project_references: ProjectReferenceFileMapperBuilder<'db>,

    path_for_lib_file_cache: FxHashMap<String, P<'db, LibFile>>,
    pub(crate) path_for_lib_file_resolutions: FxHashMap<Path, LibResolution<'db>>,

    // contentMapperMu guards the content-mapper bookkeeping below, which is written concurrently as
    // content-mapped files are parsed across worker goroutines.
    pub(crate) content_mapper_mu: Mutex<ContentMapperBookkeeping<'db>>,
    module_resolution_error: Option<String>,
}

// fileloader.go:65-68, the fields `contentMapperMu` guards. Go keys by `*contentmapper.Mapper`; the keys here are the
// mappers' addresses (references into the command line's `content_mappers()`).
#[derive(Default)]
pub struct ContentMapperBookkeeping<'db> {
    content_mapper_failures: FxHashMap<usize, usize>,
    content_mapper_unavailable_set: FxHashSet<usize>,
    pub(crate) content_mapper_diagnostics: Vec<P<'db, Diagnostic<'db>>>,
}

fn mapper_key(mapper: &Mapper) -> usize {
    std::ptr::from_ref(mapper) as usize
}

pub struct RedirectsFile {
    // Index of file at which this redirect file needs to be iterated
    pub(crate) index: usize,
    pub(crate) file_name: String,
    pub(crate) path: Path,
    pub(crate) target: Path,
}

// fileloader.go:90
#[derive(Clone, Debug)]
pub struct DuplicateSourceFile {
    pub parse_options: SourceFileParseOptions,
    // ContentMapperParseOptions are the acquire-time options for a content-mapped parse-cache entry.
    pub content_mapper_parse_options: SourceFileParseOptions,
    pub hash: u128,
    pub script_kind: ScriptKind,
    // ContentMapper is the identity of the content mapper that produced this file,
    // or "" if the file is not content-mapped.
    pub content_mapper: String,
    // IsContentMapperFailureStub reports whether the file is an empty placeholder
    // from a failed transform.
    pub is_content_mapper_failure_stub: bool,
}

pub struct ProcessedFiles<'db> {
    pub(crate) files: Box<[P<'db, SourceFile<'db>>]>,
    // duplicateSourceFiles tracks parsed files loaded during program construction
    // that were later dropped from the final program, such as losing filename
    // casing variants for the same path or files hidden behind package redirect
    // deduplication. Their parse-cache acquires still need to be balanced when
    // the program is disposed.
    pub(crate) duplicate_source_files: Vec<DuplicateSourceFile>,
    pub(crate) files_by_path: FxHashMap<Path, P<'db, SourceFile<'db>>>,
    pub(crate) project_reference_file_mapper: Arc<ProjectReferenceFileMapper<'db>>,
    pub(crate) loader_host: Arc<dyn module::ResolutionHost<'db> + 'db>,
    pub(crate) base_region: Option<tsrs_core::arena::Region>,
    pub(crate) missing_files: Vec<String>,
    pub(crate) resolved_modules: FxHashMap<Path, ModeAwareCache<'db, P<'db, ResolvedModule<'db>>>>,
    pub(crate) type_resolutions_in_file:
        FxHashMap<Path, ModeAwareCache<'db, P<'db, ResolvedTypeReferenceDirective<'db>>>>,
    pub(crate) source_file_meta_datas: FxHashMap<Path, SourceFileMetaData>,
    pub(crate) jsx_runtime_import_specifiers:
        FxHashMap<Path, P<'db, JsxRuntimeImportSpecifier<'db>>>,
    pub(crate) import_helpers_import_specifiers: FxHashMap<Path, P<'db, Node<'db>>>,
    pub(crate) lib_files: FxHashMap<Path, P<'db, LibFile>>,
    // Files found by searching node_modules (their data's lowest depth is above 0).
    pub(crate) source_files_found_searching_node_modules: rustc_hash::FxHashSet<Path>,
    pub(crate) file_include_data: FileIncludeData<'db>,
    // if file was included using source file and its output is actually part of program
    // this contains mapping from output to source file
    pub(crate) output_file_to_project_reference_source: FxHashMap<Path, String>,
    // Key is a file path. Value is the list of files that redirect to it (same package, different install location)
    pub(crate) redirect_targets_map: FxHashMap<Path, Vec<String>>,
    // filesByPath for redirect files
    pub(crate) redirect_files_by_path: FxHashMap<Path, RedirectsFile>,
    // Program-level diagnostics reported when a content mapper fails fatally (reported once per mapper).
    pub(crate) content_mapper_diagnostics: Vec<P<'db, Diagnostic<'db>>>,
    pub(crate) finished_processing: bool,
}

pub struct JsxRuntimeImportSpecifier<'db> {
    pub(crate) module_reference: String,
    pub(crate) specifier: P<'db, Node<'db>>,
}

// fileloader.go:337 (Go runs it on the loader before creating the resolver; it only needs the options and the host,
// and returns the builder the loader keeps)
fn add_project_reference_tasks<'db>(
    db: tsrs_tsoptions::ConfigDb<'db>,
    ctx: &Context,
    opts: &ProgramConfig<'db>,
    host: &Arc<dyn CompilerHost<'db> + 'db>,
    _single_threaded: bool,
) -> ProjectReferenceFileMapperBuilder<'db> {
    let mut mapper =
        ProjectReferenceFileMapper::new(opts.config, opts.can_use_project_reference_source());
    let resolution_host = loader_resolution_host(Arc::clone(host), Some(opts));
    let project_references = opts.config.resolved_project_reference_paths();
    if !project_references.is_empty() {
        let mut parser = ProjectReferenceParser::new(&**host);
        let mut root_tasks = parser.create_project_reference_parse_tasks(project_references);
        parser.parse(db, ctx, &mut root_tasks, &mut mapper);
    }
    ProjectReferenceFileMapperBuilder::new(mapper, resolution_host)
}

pub(crate) fn process_all_program_files<'db>(
    db: crate::ProgramDb<'db>,
    ctx: &Context,
    opts: &ProgramOptions<'db>,
    single_threaded: bool,
) -> Result<(ProcessedFiles<'db>, Arc<module::ResolutionData<'db>>, Option<String>), ContextError> {
    let _regions = crate::programregions::enter(opts.regions.as_deref());
    let compiler_options = opts.config.compiler_options().unwrap();
    let root_files = opts.config.file_names();
    let content_mapper_extensions = opts.config.content_mapper_extensions();
    let supported_extensions =
        tsoptions::get_supported_extensions(Some(&compiler_options), &content_mapper_extensions);
    let supported_extensions_with_json_if_resolve_json_module =
        tsoptions::get_supported_extensions_with_json_if_resolve_json_module(
            Some(&compiler_options),
            &supported_extensions,
        );
    let max_node_module_js_depth = compiler_options.max_node_module_js_depth.unwrap_or(0);
    let host = Arc::clone(&opts.host);
    let project_references =
        add_project_reference_tasks(db, ctx, &opts.program_config(), &host, single_threaded);
    if let Some(err) = ctx.err() {
        return Err(err);
    }
    let resolver_options = module::ResolverOptions {
        host: module::ResolverHost::Shared(Arc::clone(&project_references.host)),
        compiler_options,
        typings_location: opts.typings_location.clone(),
        project_name: opts.project_name.clone(),
        mapped_project_sources: project_references.mapper.content_mapped_sources(),
        extra_extensions: content_mapper_extensions.clone(),
        content_mapper_file_matcher: Some(opts.config.shared_content_mapper_file_matcher()),
        package_json_cache: None,
        shared_module_resolution_cache: None,
    };
    let resolver: Box<dyn Resolver<'db> + 'db> = match &opts.create_module_resolver {
        Some(create) => create(resolver_options),
        None => Box::new(module::new_resolver(db, resolver_options).with_shared_paths()),
    };
    let mut loader = FileLoader {
        db,
        opts: opts.program_config(),
        host: Arc::clone(&host),
        resolver,
        default_library_path: tspath::get_normalized_absolute_path(
            host.default_library_path(),
            host.get_current_directory(),
        ),
        compare_paths_options: ComparePathsOptions {
            use_case_sensitive_file_names: host.fs().use_case_sensitive_file_names(),
            current_directory: host.get_current_directory().to_string(),
        },
        files_parser: FilesParser::new(
            single_threaded,
            max_node_module_js_depth,
            opts.min_parallel_round_files,
        ),
        root_tasks: Vec::with_capacity(
            root_files.len() + compiler_options.lib.as_ref().map_or(0, std::vec::Vec::len),
        ),
        tasks: Vec::new(),
        total_file_count: 0,
        lib_file_count: 0,
        factory: NodeFactory::fresh(db),
        project_references,
        path_for_lib_file_cache: FxHashMap::default(),
        path_for_lib_file_resolutions: FxHashMap::default(),
        supported_extensions,
        supported_extensions_with_json_if_resolve_json_module,
        content_mapper_mu: Mutex::new(ContentMapperBookkeeping::default()),
        module_resolution_error: None,
    };
    let roots_start = tsrs_core::phases::Timer::new(compiler_options.diagnostics_enabled());
    // The lookups (a file_exists per root file) are independent; tasks are still created in root order. Go stops
    // before the next root once the context is cancelled; a lookup then gives None and the tasks stop there.
    let curr_dir = host.get_current_directory().to_string();
    let lookup = |(index, root_file): (usize, &String)| {
        if ctx.is_canceled() {
            return None;
        }
        let _regions = crate::programregions::enter(opts.regions.as_deref());
        let abs_path = tspath::get_normalized_absolute_path(root_file, &curr_dir);
        let looked_up = source_file_from_reference(
            &compiler_options,
            host.fs(),
            &loader.supported_extensions,
            &loader.supported_extensions_with_json_if_resolve_json_module,
            &abs_path,
            opts.config.root_file_name_for_diagnostic(index),
        );
        // The task's path, which `filesParser::start` would otherwise compute from the task's file name on this thread.
        let name = if looked_up.1.is_some() { &abs_path } else { &looked_up.0 };
        let path = tspath::to_path(
            name,
            host.get_current_directory(),
            host.fs().use_case_sensitive_file_names(),
        );
        Some((abs_path, looked_up, path))
    };
    let looked_up: Vec<
        Option<(String, (String, Option<SourceFileFromReferenceDiagnostic>), Path)>,
    > = if single_threaded || root_files.len() < opts.min_parallel_round_files {
        root_files.iter().enumerate().map(lookup).collect()
    } else {
        use rayon::prelude::*;
        let pool = if opts.size_load_pool {
            crate::program::load_pool(root_files.len())
        } else {
            crate::program::worker_pool()
        };
        pool.install(|| root_files.par_iter().enumerate().map(lookup).collect())
    };
    for (index, looked_up) in looked_up.into_iter().enumerate() {
        let Some((abs_path, (resolved_file, diagnostic), path)) = looked_up else {
            break;
        };
        if ctx.is_canceled() {
            break;
        }
        let reason = FileIncludeReason::new(FileIncludeKind::RootFile(index));
        loader.add_root_file_task_with(
            abs_path,
            resolved_file,
            diagnostic,
            None,
            P::new(db, reason),
            path,
        );
    }
    roots_start.record("Program: root file lookups");
    if !root_files.is_empty() && compiler_options.no_lib.is_false_or_unknown() {
        if compiler_options.lib.is_none() {
            let name = tsoptions::get_default_lib_file_name(&compiler_options);
            let lib_file = loader.path_for_lib_file(name);
            let reason = FileIncludeReason::new(FileIncludeKind::LibFile(None));
            loader.add_root_task(&lib_file.path.clone(), Some(lib_file), P::new(db, reason));
        } else {
            for (index, lib) in compiler_options.lib.as_deref().unwrap_or(&[]).iter().enumerate() {
                if let Some(name) = tsoptions::get_lib_file_name(lib) {
                    let lib_file = loader.path_for_lib_file(&name);
                    let reason = FileIncludeReason::new(FileIncludeKind::LibFile(Some(index)));
                    loader.add_root_task(
                        &lib_file.path.clone(),
                        Some(lib_file),
                        P::new(db, reason),
                    );
                }
                // !!! error on unknown name
            }
        }
    }

    if !root_files.is_empty() && !opts.skip_module_resolution {
        loader.add_automatic_type_directive_tasks();
    }

    let root_tasks = loader.root_tasks.clone();
    tsrs_core::phases::time(
        compiler_options.diagnostics_enabled(),
        "Program: file graph (parse + resolve)",
        || {
            FilesParser::parse(ctx, &mut loader, &root_tasks);
        },
    );
    if let Some(err) = ctx.err() {
        return Err(err);
    }

    let processed = tsrs_core::phases::time(
        compiler_options.diagnostics_enabled(),
        "Program: collect files",
        || FilesParser::get_processed_files(ctx, &mut loader),
    );
    let Some(processed) = processed else {
        return Err(ctx.err().unwrap_or(ContextError::Canceled));
    };
    let resolution_data = loader.resolver.get_resolution_data();
    let module_resolution_error = loader.module_resolution_error.take();
    // tsrs-only: the loader's tasks and maps and the resolver's caches (heap only; nothing the program refers to) are
    // freed on a helper thread while the program is set up, not on this thread (vscode: 3-4 ms of frees).
    if !single_threaded {
        let FileLoader { tasks, files_parser, resolver, .. } = loader;
        drop((tasks, files_parser, resolver));
    }
    Ok((processed, resolution_data, module_resolution_error))
}

impl<'db> FileLoader<'db> {
    pub(crate) fn to_path(&self, file: &str) -> Path {
        tspath::to_path(
            file,
            self.host.get_current_directory(),
            self.host.fs().use_case_sensitive_file_names(),
        )
    }

    fn new_task(&mut self, task: ParseTask<'db>) -> TaskId {
        self.tasks.push(task);
        self.tasks.len() - 1
    }

    fn add_root_task(
        &mut self,
        file_name: &str,
        lib_file: Option<P<'db, LibFile>>,
        include_reason: P<'db, FileIncludeReason<'db>>,
    ) {
        let abs_path =
            tspath::get_normalized_absolute_path(file_name, self.host.get_current_directory());
        if self.opts.config.compiler_options().unwrap().allow_non_ts_extensions.is_true()
            || tspath::has_extension(&abs_path)
        {
            let mut task = ParseTask::new(abs_path);
            task.lib_file = lib_file;
            task.include_reason = Some(include_reason);
            let id = self.new_task(task);
            self.root_tasks.push(id);
        }
    }

    fn add_root_file_task_with(
        &mut self,
        abs_path: String,
        resolved_file: String,
        diagnostic: Option<SourceFileFromReferenceDiagnostic>,
        lib_file: Option<P<'db, LibFile>>,
        include_reason: P<'db, FileIncludeReason<'db>>,
        path: Path,
    ) {
        let mut root_task = ParseTask::new(resolved_file);
        root_task.path = path;
        root_task.lib_file = lib_file;
        root_task.include_reason = Some(include_reason);
        if let Some(diagnostic) = diagnostic {
            root_task.normalized_file_path = abs_path.into();
            root_task.failed_lookup = true;
            root_task.data().processing_diagnostics =
                vec![ProcessingDiagnostic::explaining(IncludeExplainingDiagnostic {
                    file: None,
                    diagnostic_reason: Some(include_reason),
                    message: diagnostic.message,
                    args: diagnostic.args,
                })];
        }
        let id = self.new_task(root_task);
        self.root_tasks.push(id);
    }

    fn add_automatic_type_directive_tasks(&mut self) {
        let compiler_options = self.opts.config.compiler_options().unwrap();
        let containing_directory = if compiler_options.config_file_path.is_empty() {
            self.host.get_current_directory().to_string()
        } else {
            tspath::get_directory_path(&compiler_options.config_file_path)
        };
        let containing_file_name =
            tspath::combine_paths(&containing_directory, &[module::INFERRED_TYPES_CONTAINING_FILE]);
        let mut task = ParseTask::new(containing_file_name);
        task.is_for_automatic_type_directive = true;
        let id = self.new_task(task);
        self.root_tasks.push(id);
    }

    pub(crate) fn resolve_automatic_type_directives(
        &self,
        ctx: &Context,
        containing_file_name: &str,
    ) -> (
        Vec<ResolvedRef<'db>>,
        ModeAwareCache<'db, P<'db, ResolvedTypeReferenceDirective<'db>>>,
        Vec<DiagAndArgs>,
        Vec<ProcessingDiagnostic<'db>>,
    ) {
        let mut to_parse = Vec::new();
        let mut type_resolutions_in_file = ModeAwareCache::default();
        let mut type_resolutions_trace = Vec::new();
        let mut p_diagnostics = Vec::new();
        let automatic_type_directive_names = module::get_automatic_type_directive_names(
            &self.opts.config.compiler_options().unwrap(),
            self.host.get_current_directory(),
            self.host.fs(),
        );
        for name in automatic_type_directive_names {
            if ctx.is_canceled() {
                break;
            }
            // Under node16/nodenext module resolution, load `types`/ata include names as cjs resolution results by passing an `undefined` mode.
            // Under bundler module resolution, this also triggers the "import" condition to be used.
            let resolution_mode = ModuleKind::NONE;
            let (resolved, trace) = self.resolver.resolve_type_reference_directive(
                &name,
                containing_file_name,
                resolution_mode,
                None,
            );
            let type_reference = alloc_str(self.db, &name);
            type_resolutions_in_file
                .insert(ModeAwareCacheKey::new(self.db, type_reference, resolution_mode), resolved);
            type_resolutions_trace.extend(trace);
            if resolved.is_resolved() {
                let reason =
                    FileIncludeReason::new(FileIncludeKind::AutomaticTypeDirectiveFile(P::new(
                        self.db,
                        AutomaticTypeDirectiveFileData {
                            type_reference,
                            package_id: resolved.package_id,
                        },
                    )));
                to_parse.push(ResolvedRef {
                    file_name: std::borrow::Cow::Borrowed(resolved.resolved_file_name),
                    increase_depth: resolved.is_external_library_import,
                    elide_on_depth: false,
                    include_reason: P::new(self.db, reason),
                    package_id: PackageSource::Directive(resolved).nonempty(),
                });
            } else {
                let reason =
                    FileIncludeReason::new(FileIncludeKind::AutomaticTypeDirectiveFile(P::new(
                        self.db,
                        AutomaticTypeDirectiveFileData {
                            type_reference,
                            package_id: tsrs_module::PackageId::default(),
                        },
                    )));
                p_diagnostics.push(ProcessingDiagnostic::explaining(IncludeExplainingDiagnostic {
                    file: None,
                    diagnostic_reason: Some(P::new(self.db, reason)),
                    message: &diagnostics::CANNOT_FIND_TYPE_DEFINITION_FILE_FOR_0,
                    args: vec![name],
                }));
            }
        }
        (to_parse, type_resolutions_in_file, type_resolutions_trace, p_diagnostics)
    }

    pub(crate) fn sort_libs(&self, lib_files: &mut [P<'db, SourceFile<'db>>]) {
        // Replacement libraries share a priority, so preserve their discovery order.
        // This is the stable counterpart of Go's slices.SortStableFunc.
        lib_files.sort_by_key(|f| self.get_default_lib_file_priority(*f));
    }

    fn get_default_lib_file_priority(&self, a: P<'db, SourceFile<'db>>) -> usize {
        // defaultLibraryPath and a.FileName() are absolute and normalized; a prefix check should suffice.
        let default_library_path =
            tspath::remove_trailing_directory_separator(&self.default_library_path);
        let a_file_name = a.file_name();

        if a_file_name.starts_with(default_library_path)
            && a_file_name.len() > default_library_path.len()
            && a_file_name.as_bytes()[default_library_path.len()] == b'/'
        {
            // avoid tspath.GetBaseFileName; we know these paths are already absolute and normalized.
            let basename = &a_file_name[a_file_name.rfind('/').unwrap() + 1..];
            if basename == "lib.d.ts" || basename == "lib.es6.d.ts" {
                return 0;
            }
            let name = basename.strip_prefix("lib.").unwrap_or(basename);
            let name = name.strip_suffix(".d.ts").unwrap_or(name);
            if let Some(index) = tsoptions::LIBS.iter().position(|l| *l == name) {
                return index + 1;
            }
        }
        tsoptions::LIBS.len() + 2
    }

    pub(crate) fn load_source_file_meta_data(&self, file_name: &str) -> SourceFileMetaData {
        source_file_meta_data(&self.opts, &*self.resolver, &self.project_references, file_name)
    }

    fn parse_options_for_task(&self, t: TaskId) -> SourceFileParseOptions {
        let task = &self.tasks[t];
        parse_options_for(
            &*self.host,
            &self.project_references,
            &task.normalized_file_path,
            &task.path,
            &task.metadata(),
        )
    }

    // fileloader.go:426
    pub(crate) fn parse_source_file(
        &self,
        ctx: &Context,
        t: TaskId,
    ) -> Option<P<'db, SourceFile<'db>>> {
        if ctx.is_canceled() {
            return None;
        }
        let is_root = self.tasks[t].include_reason.is_some_and(|r| r.is_root_file());
        crate::fileregions::parse_task(is_root, self.opts.regions.as_ref(), || {
            self.source_file_parser().parse_source_file(self.db, self.parse_options_for_task(t))
        })
    }

    fn source_file_parser(&self) -> SourceFileParser<'db, '_> {
        SourceFileParser {
            project_references: &self.project_references.mapper,
            host: &*self.host,
            content_mapper_mu: &self.content_mapper_mu,
        }
    }
}

// The parts of the file loader that parsing a file reads and writes (Go's `fileLoader` receiver of parseSourceFile
// and the content-mapper methods), shared by the sequential load and the parallel parse ahead of it
// (filesparser.rs `prefetch`), which Go's work group runs concurrently too.
#[derive(Clone, Copy)]
pub struct SourceFileParser<'db, 'a> {
    project_references: &'a ProjectReferenceFileMapper<'db>,
    host: &'a dyn CompilerHost<'db>,
    content_mapper_mu: &'a Mutex<ContentMapperBookkeeping<'db>>,
}

impl<'db> SourceFileParser<'db, '_> {
    // fileloader.go:415, from where the parse options are known.
    pub(crate) fn parse_source_file(
        &self,
        db: tsrs_ast::Db<'db>,
        parse_options: SourceFileParseOptions,
    ) -> Option<P<'db, SourceFile<'db>>> {
        let config =
            self.project_references.get_content_mapper_config_for_source(&parse_options.path).get();
        if let Some(mapper) = config.get_content_mapper_for_file_name(&parse_options.file_name) {
            return self.parse_content_mapped_file(db, parse_options, config, mapper);
        }
        self.host.get_source_file(parse_options)
    }

    // parseContentMappedFile produces a content-mapped virtual source file via the host's content
    // mapper, preserving the original file name and retaining the untransformed text on the
    // source file. Content mapper extensions only reach the parser when content mappers are configured.
    //
    // When initialization fails, one program diagnostic is reported and the mapper is not attempted for
    // subsequent files. Other failures produce per-file diagnostics and count toward a failure budget; after
    // maxContentMapperFailures, one program diagnostic reports that the mapper was disabled and subsequent
    // files are silently substituted with empty files. It returns nil only if the file cannot be read.
    // fileloader.go:443
    fn parse_content_mapped_file(
        &self,
        db: tsrs_ast::Db<'db>,
        opts: SourceFileParseOptions,
        config: &tsoptions::ParsedCommandLine<'db>,
        mapper: &Mapper,
    ) -> Option<P<'db, SourceFile<'db>>> {
        let label = mapper.diagnostic_name();
        let transform_identity = self.get_content_mapper_transform_identity(config, mapper);
        if self.content_mapper_unavailable(Some(mapper)) {
            // The mapper failed initialization or exceeded its failure budget; add the file empty without re-reporting.
            return Some(self.empty_content_mapped_file(
                db,
                opts,
                &mapper.identity(),
                &transform_identity,
            ));
        }
        match self.host.get_content_mapped_source_files(opts.clone(), mapper) {
            Err(err) => {
                let source_file = self.empty_content_mapped_file(
                    db,
                    opts,
                    &mapper.identity(),
                    &transform_identity,
                );
                if err.is_project_unavailable() {
                    debug_assert!(
                        !self.project_references.use_source_of_project_reference
                            || (self.host.content_mapper_project().is_none()
                                && !self
                                    .project_references
                                    .config
                                    .compiler_options()
                                    .is_some_and(|options| options.run_external_code.is_true())),
                        "content mapper `{label}` in `{}` returned ProjectUnavailable with external code enabled on a host using project reference sources",
                        config.config_name(),
                    );
                    let (file, loc) =
                        tsoptions::get_content_mapper_diagnostic_location(config, mapper);
                    self.record_content_mapper_unavailable(mapper, new_diagnostic(db, file, loc, &diagnostics::CONTENT_MAPPERS_REQUIRE_THE_RUN_EXTERNAL_CODE_COMMAND_LINE_FLAG_TO_BE_ENABLED, &[]));
                    return Some(source_file);
                }
                // Go passes `transformError`, which is `err` itself: only a TransformError wraps another error.
                if err.as_transform_error().is_some_and(|transform_error| {
                    transform_error.kind == TransformErrorKind::Initialize
                }) {
                    self.record_content_mapper_unavailable(
                        mapper,
                        content_mapper_initialization_diagnostic(db, label, &err),
                    );
                    return Some(source_file);
                }
                if self.record_content_mapper_failure(db, mapper, label) {
                    let diagnostic = match err.as_mapping_error() {
                        Some(problem) => {
                            content_mapper_mapping_diagnostic(source_file, label, problem)
                        }
                        None => content_mapper_transform_diagnostic(source_file, label, &err),
                    };
                    let mut diagnostics = source_file.diagnostics().to_vec();
                    diagnostics.push(diagnostic);
                    source_file.set_diagnostics(&diagnostics);
                }
                Some(source_file)
            }
            Ok(files) => files.canonical,
        }
    }
}

// fileloader.go:478
fn content_mapper_transform_diagnostic<'db>(
    file: P<'db, SourceFile<'db>>,
    label: &str,
    err: &contentmapper::Error,
) -> P<'db, Diagnostic<'db>> {
    if let Some(collision) = err.as_supplemental_file_collision_error() {
        return content_mapper_transform_diagnostic_chain(
            file,
            label,
            &diagnostics::CONTENT_MAPPER_SUPPLEMENTAL_OUTPUT_FILE_0_CONFLICTS_WITH_AN_EXISTING_FILE,
            &[&collision.file_name],
        );
    }
    // Only a TransformError wraps another error, so the errors.AsType calls on `transformError` below look through
    // the same chain as these on `err`.
    if let Some(transform_error) = err.as_transform_error() {
        match transform_error.kind {
            TransformErrorKind::Initialize => {
                if let Some(initialize_error) = err.as_initialize_error() {
                    match initialize_error.kind {
                        InitializeErrorKind::PositionEncoding => {
                            return content_mapper_transform_diagnostic_chain(
                                file,
                                label,
                                &diagnostics::THE_CONTENT_MAPPER_SELECTED_UNSUPPORTED_POSITION_ENCODING_0,
                                &[&initialize_error.position_encoding.0],
                            );
                        }
                        InitializeErrorKind::EmptyDiagnosticSource => {
                            return content_mapper_transform_diagnostic_chain(file, label, &diagnostics::THE_CONTENT_MAPPER_DIAGNOSTIC_SOURCE_MUST_NOT_BE_EMPTY, &[]);
                        }
                        InitializeErrorKind::ReservedDiagnosticSource => {
                            return content_mapper_transform_diagnostic_chain(
                                file,
                                label,
                                &diagnostics::THE_CONTENT_MAPPER_DIAGNOSTIC_SOURCE_0_IS_RESERVED_BY_TYPE_SCRIPT,
                                &[&initialize_error.diagnostic_source],
                            );
                        }
                        _ => {}
                    }
                }
                return content_mapper_transform_diagnostic_chain(
                    file,
                    label,
                    &diagnostics::THE_CONTENT_MAPPER_PROCESS_COULD_NOT_BE_STARTED_OR_INITIALIZED,
                    &[],
                );
            }
            TransformErrorKind::Project => {
                return content_mapper_transform_diagnostic_chain(
                    file,
                    label,
                    content_mapper_project_error_diagnostic(err),
                    &[],
                );
            }
            TransformErrorKind::Request => {
                return content_mapper_transform_diagnostic_chain(
                    file,
                    label,
                    &diagnostics::THE_CONTENT_MAPPER_PROCESS_FAILED_WHILE_HANDLING_THE_TRANSFORM_REQUEST,
                    &[],
                );
            }
            TransformErrorKind::Response => {
                if let Some(extension_error) = err.as_invalid_virtual_extension_error() {
                    return content_mapper_transform_diagnostic_chain(
                        file,
                        label,
                        &diagnostics::THE_CONTENT_MAPPER_RETURNED_AN_OUTPUT_WITH_UNSUPPORTED_VIRTUAL_EXTENSION_0,
                        &[&extension_error.extension],
                    );
                }
                if let Some(directive_error) = err.as_diagnostic_directive_error() {
                    let mut detail = match directive_error.kind {
                        DiagnosticDirectiveErrorKind::InvalidRange => new_compiler_diagnostic(file.db,
                            &diagnostics::DIAGNOSTIC_DIRECTIVE_0_RETURNED_BY_THE_CONTENT_MAPPER_HAS_AN_INVALID_RANGE,
                            &[&directive_error.index],
                        ),
                        DiagnosticDirectiveErrorKind::InvalidPolicy => new_compiler_diagnostic(file.db,
                            &diagnostics::THE_CONTENT_MAPPER_RETURNED_A_DIAGNOSTIC_DIRECTIVE_WITH_INVALID_POLICY_0,
                            &[&directive_error.policy],
                        ),
                        DiagnosticDirectiveErrorKind::ExpectMissingUnusedDiagnostic => new_compiler_diagnostic(file.db,
                            &diagnostics::DIAGNOSTIC_DIRECTIVE_0_RETURNED_BY_THE_CONTENT_MAPPER_MUST_SPECIFY_UNUSED_EXPECT_DIRECTIVE_INDEX_WHEN_THERE_IS_NOT_EXACTLY_ONE_UNUSED_EXPECT_DIRECTIVE_DIAGNOSTICS_ENTRY,
                            &[&directive_error.index],
                        ),
                        DiagnosticDirectiveErrorKind::InvalidUnusedDiagnosticIndex => new_compiler_diagnostic(file.db,
                            &diagnostics::DIAGNOSTIC_DIRECTIVE_0_RETURNED_BY_THE_CONTENT_MAPPER_HAS_AN_INVALID_UNUSED_EXPECT_DIRECTIVE_INDEX,
                            &[&directive_error.index],
                        ),
                        DiagnosticDirectiveErrorKind::Overlap => new_compiler_diagnostic(file.db,
                            &diagnostics::THE_CONTENT_MAPPER_RETURNED_DIAGNOSTIC_DIRECTIVES_WITH_OVERLAPPING_VIRTUAL_RANGES,
                            &[],
                        ),
                    };
                    if let Some(supplemental_index) = directive_error.supplemental_index {
                        detail = ast::new_diagnostic_chain(file.db,
                            detail,
                            &diagnostics::THE_INVALID_DIAGNOSTIC_DIRECTIVE_IS_IN_SUPPLEMENTAL_OUTPUT_0_RETURNED_BY_THE_CONTENT_MAPPER,
                            &[&supplemental_index],
                        );
                    }
                    return content_mapper_transform_diagnostic_with_detail(file, label, detail);
                }
                return content_mapper_transform_diagnostic_chain(
                    file,
                    label,
                    &diagnostics::THE_CONTENT_MAPPER_RETURNED_AN_INVALID_TRANSFORM_RESPONSE,
                    &[],
                );
            }
            TransformErrorKind::Mappings => {
                return new_diagnostic(file.db,
                    Some(file),
                    TextRange::new(0, 0),
                    &diagnostics::THE_CONTENT_MAPPER_0_DID_NOT_PROVIDE_THE_REQUIRED_POSITION_MAPPINGS,
                    &[&label],
                );
            }
            TransformErrorKind::Unknown => {}
        }
    }
    new_diagnostic(
        file.db,
        Some(file),
        TextRange::new(0, 0),
        &diagnostics::THE_CONTENT_MAPPER_0_FAILED_TO_TRANSFORM_THIS_FILE,
        &[&label],
    )
}

// ContentMapperProjectErrorDiagnostic returns the localized diagnostic message for a project setup error.
// fileloader.go:536
pub fn content_mapper_project_error_diagnostic(err: &contentmapper::Error) -> &'static Message {
    if let Some(project_error) = err.as_project_error() {
        match project_error.kind {
            ProjectErrorKind::MalformedResponse => {
                return &diagnostics::THE_CONTENT_MAPPER_RETURNED_A_PROJECT_RESPONSE_THAT_COULD_NOT_BE_DECODED;
            }
            ProjectErrorKind::MissingConfigIdentity => {
                return &diagnostics::THE_CONTENT_MAPPER_DID_NOT_RETURN_CONFIG_IDENTITY_WHICH_IS_REQUIRED_WHEN_THE_CONTENT_MAPPER_HAS_DYNAMIC_CONFIG_COLON_TRUE_IN_ITS_PACKAGE_JSON;
            }
            ProjectErrorKind::NonAbsoluteWatchedFile => {
                return &diagnostics::THE_CONTENT_MAPPER_RETURNED_A_NON_ABSOLUTE_PATH_IN_WATCHED_FILES;
            }
            ProjectErrorKind::UnexpectedConfigIdentity => {
                return &diagnostics::THE_CONTENT_MAPPER_RETURNED_CONFIG_IDENTITY_WHICH_IS_ONLY_ALLOWED_WHEN_IT_DECLARES_DYNAMIC_CONFIG_COLON_TRUE_IN_ITS_PACKAGE_JSON;
            }
            ProjectErrorKind::UnexpectedWatchedFiles => {
                return &diagnostics::THE_CONTENT_MAPPER_RETURNED_WATCHED_FILES_WHICH_IS_ONLY_ALLOWED_WHEN_IT_DECLARES_DYNAMIC_CONFIG_COLON_TRUE_IN_ITS_PACKAGE_JSON;
            }
        }
    }
    &diagnostics::THE_CONTENT_MAPPER_PROCESS_FAILED_WHILE_HANDLING_THE_PROJECT_REQUEST
}

// fileloader.go:554
fn content_mapper_transform_diagnostic_chain<'db>(
    file: P<'db, SourceFile<'db>>,
    label: &str,
    message: &'static Message,
    args: &[&dyn std::fmt::Display],
) -> P<'db, Diagnostic<'db>> {
    content_mapper_transform_diagnostic_with_detail(
        file,
        label,
        new_compiler_diagnostic(file.db, message, args),
    )
}

// fileloader.go:558
fn content_mapper_transform_diagnostic_with_detail<'db>(
    file: P<'db, SourceFile<'db>>,
    label: &str,
    detail: P<'db, Diagnostic<'db>>,
) -> P<'db, Diagnostic<'db>> {
    new_diagnostic(
        file.db,
        Some(file),
        TextRange::new(0, 0),
        &diagnostics::THE_CONTENT_MAPPER_0_FAILED_TO_TRANSFORM_THIS_FILE,
        &[&label],
    )
    .add_message_chain(detail)
}

// contentMapperMappingDiagnostic builds the diagnostic reported against a mapper that produced an
// invalid span map, including the offsets involved so the mapper's author can locate the problem.
// fileloader.go:569
fn content_mapper_mapping_diagnostic<'db>(
    file: P<'db, SourceFile<'db>>,
    label: &str,
    problem: &tsrs_spanmap::MappingError,
) -> P<'db, Diagnostic<'db>> {
    let loc = TextRange::new(0, 0);
    match problem.kind {
        MappingErrorKind::Overlap => new_diagnostic(file.db,
            Some(file),
            loc,
            &diagnostics::THE_CONTENT_MAPPER_0_PRODUCED_OVERLAPPING_OR_OUT_OF_ORDER_POSITION_MAPPINGS_NEAR_VIRTUAL_OFFSET_1,
            &[&label, &problem.virtual_pos],
        ),
        MappingErrorKind::OutOfBounds => new_diagnostic(file.db,
            Some(file),
            loc,
            &diagnostics::THE_CONTENT_MAPPER_0_PRODUCED_A_POSITION_MAPPING_THAT_POINTS_OUTSIDE_THE_ORIGINAL_CONTENT_ORIGINAL_OFFSET_1,
            &[&label, &problem.original_pos],
        ),
        MappingErrorKind::VerbatimMismatch => new_diagnostic(file.db,
            Some(file),
            loc,
            &diagnostics::THE_CONTENT_MAPPER_0_PRODUCED_A_VERBATIM_MAPPING_THAT_DOES_NOT_MATCH_THE_ORIGINAL_CONTENT_VIRTUAL_OFFSET_1_ORIGINAL_OFFSET_2,
            &[&label, &problem.virtual_pos, &problem.original_pos],
        ),
        MappingErrorKind::Kind => new_diagnostic(file.db,
            Some(file),
            loc,
            &diagnostics::THE_CONTENT_MAPPER_0_PRODUCED_A_POSITION_MAPPING_WITH_AN_INVALID_KIND_NEAR_VIRTUAL_OFFSET_1,
            &[&label, &problem.virtual_pos],
        ),
        MappingErrorKind::Feature => new_diagnostic(file.db,
            Some(file),
            loc,
            &diagnostics::THE_CONTENT_MAPPER_0_PRODUCED_INVALID_MAPPING_FEATURES_NEAR_ORIGINAL_OFFSET_1,
            &[&label, &problem.original_pos],
        ),
    }
}

impl<'db> SourceFileParser<'db, '_> {
    // The mapper's transform identity: the content mapper project's answer when it gives one, else
    // `Mapper::transform_identity` (an xxh3-128 fingerprint of the mapper's identity, its definition's options and the
    // compiler options it declared) as 32 hex digits.
    // fileloader.go:590
    fn get_content_mapper_transform_identity(
        &self,
        config: &tsoptions::ParsedCommandLine<'db>,
        mapper: &Mapper,
    ) -> String {
        if let Some(project) = self.host.content_mapper_project()
            && let Ok(identity) = project.identity(mapper)
        {
            return identity;
        }
        format!("{:032x}", mapper.transform_identity(config.compiler_options().as_deref()))
    }

    // fileloader.go:599
    // emptyContentMappedFile produces an empty TypeScript source file for a content-mapped file whose
    // transform could not be used, retaining the original content for diagnostics. Importers see it as an
    // empty module rather than triggering a "cannot find module" error. It is still marked as content-mapped
    // so it is excluded from emit like a successfully mapped file.
    fn empty_content_mapped_file(
        &self,
        db: tsrs_ast::Db<'db>,
        opts: SourceFileParseOptions,
        mapper_identity: &str,
        transform_identity: &str,
    ) -> P<'db, SourceFile<'db>> {
        let content = self.host.fs().read_file(&opts.file_name).unwrap_or_default();
        let virtual_file_name = format!("{}{}", opts.file_name, tspath::EXTENSION_TS);
        let source_file = tsrs_parser::parse_source_file(db, opts.clone(), "", ScriptKind::TS);
        source_file.set_content_mapper_info(ContentMapperSourceFileInfo {
            content_mapper: mapper_identity.into(),
            transform_identity: transform_identity.into(),
            parse_options: opts,
            virtual_file_name,
            original_text: content.into(),
            ..Default::default()
        });
        source_file
    }
}

// ContentMapperInitializationDiagnostic returns a fileless diagnostic for a mapper initialization failure.
// fileloader.go:613
fn content_mapper_initialization_diagnostic<'db>(
    db: tsrs_ast::Db<'db>,
    label: &str,
    err: &contentmapper::Error,
) -> P<'db, Diagnostic<'db>> {
    let mut label = label;
    if let Some(initialize_error) = err.as_initialize_error()
        && label.is_empty()
    {
        label = &initialize_error.mapper_name;
    }
    let diagnostic = new_compiler_diagnostic(
        db,
        &diagnostics::THE_CONTENT_MAPPER_0_COULD_NOT_BE_INITIALIZED,
        &[&label],
    );
    if let Some(initialize_error) = err.as_initialize_error() {
        let detail = match initialize_error.kind {
            InitializeErrorKind::ProcessStart => new_compiler_diagnostic(db,
                &diagnostics::THE_CONTENT_MAPPER_COMMAND_0_COULD_NOT_BE_STARTED_COLON_1,
                &[&initialize_error.command, &initialize_error.detail],
            ),
            InitializeErrorKind::ProcessExit => new_compiler_diagnostic(db,
                &diagnostics::THE_CONTENT_MAPPER_PROCESS_EXITED_BEFORE_RESPONDING_TO_THE_INITIALIZE_REQUEST_EXIT_CODE_0,
                &[&initialize_error.exit_code],
            ),
            InitializeErrorKind::NoResponse => new_compiler_diagnostic(db,
                &diagnostics::THE_CONTENT_MAPPER_DID_NOT_RESPOND_TO_THE_INITIALIZE_REQUEST_WITHIN_0_SECONDS,
                &[&initialize_error.timeout_seconds],
            ),
            InitializeErrorKind::InvalidResponse => new_compiler_diagnostic(db,
                &diagnostics::THE_CONTENT_MAPPER_RETURNED_AN_INITIALIZE_RESPONSE_THAT_COULD_NOT_BE_DECODED_COLON_0,
                &[&initialize_error.detail],
            ),
            InitializeErrorKind::Request => {
                new_compiler_diagnostic(db, &diagnostics::THE_CONTENT_MAPPER_S_INITIALIZE_REQUEST_FAILED_COLON_0, &[&initialize_error.detail])
            }
            InitializeErrorKind::PositionEncoding => new_compiler_diagnostic(db,
                &diagnostics::THE_CONTENT_MAPPER_SELECTED_UNSUPPORTED_POSITION_ENCODING_0,
                &[&initialize_error.position_encoding.0],
            ),
            InitializeErrorKind::EmptyDiagnosticSource => {
                new_compiler_diagnostic(db, &diagnostics::THE_CONTENT_MAPPER_DIAGNOSTIC_SOURCE_MUST_NOT_BE_EMPTY, &[])
            }
            InitializeErrorKind::ReservedDiagnosticSource => new_compiler_diagnostic(db,
                &diagnostics::THE_CONTENT_MAPPER_DIAGNOSTIC_SOURCE_0_IS_RESERVED_BY_TYPE_SCRIPT,
                &[&initialize_error.diagnostic_source],
            ),
        };
        return diagnostic.add_message_chain(detail);
    }
    diagnostic.add_message_chain(new_compiler_diagnostic(
        db,
        &diagnostics::THE_CONTENT_MAPPER_PROCESS_COULD_NOT_BE_STARTED_OR_INITIALIZED,
        &[],
    ))
}

// ContentMapperProjectDiagnostic returns a fileless diagnostic for project setup or mapper initialization.
// fileloader.go:642
pub fn content_mapper_project_diagnostic<'db>(
    db: tsrs_ast::Db<'db>,
    err: &contentmapper::Error,
) -> P<'db, Diagnostic<'db>> {
    if err.as_initialize_error().is_some() {
        return content_mapper_initialization_diagnostic(db, "", err);
    }
    new_compiler_diagnostic(db, content_mapper_project_error_diagnostic(err), &[])
}

impl<'db> SourceFileParser<'db, '_> {
    // contentMapperUnavailable reports whether mapper failed initialization or exceeded its failure budget.
    // fileloader.go:650
    fn content_mapper_unavailable(&self, mapper: Option<&Mapper>) -> bool {
        let Some(mapper) = mapper else {
            return false;
        };
        let state = self.content_mapper_mu.lock().unwrap();
        state.content_mapper_unavailable_set.contains(&mapper_key(mapper))
            || state.content_mapper_failures.get(&mapper_key(mapper)).copied().unwrap_or(0)
                >= MAX_CONTENT_MAPPER_FAILURES
    }

    // fileloader.go:659
    fn record_content_mapper_unavailable(
        &self,
        mapper: &Mapper,
        diagnostic: P<'db, Diagnostic<'db>>,
    ) {
        let mut state = self.content_mapper_mu.lock().unwrap();
        if state.content_mapper_unavailable_set.contains(&mapper_key(mapper)) {
            return;
        }
        state.content_mapper_unavailable_set.insert(mapper_key(mapper));
        state.content_mapper_diagnostics.push(diagnostic);
    }

    // recordContentMapperFailure counts a transform failure for mapper. It returns whether the failure
    // should be reported for this file (false once the mapper is already disabled). On the failure that
    // reaches maxContentMapperFailures it appends a single program diagnostic disabling the mapper.
    // fileloader.go:673
    fn record_content_mapper_failure(
        &self,
        db: tsrs_ast::Db<'db>,
        mapper: &Mapper,
        label: &str,
    ) -> bool {
        let mut state = self.content_mapper_mu.lock().unwrap();
        let failures = state.content_mapper_failures.entry(mapper_key(mapper)).or_insert(0);
        if *failures >= MAX_CONTENT_MAPPER_FAILURES {
            return false;
        }
        *failures += 1;
        if *failures >= MAX_CONTENT_MAPPER_FAILURES {
            state.content_mapper_diagnostics.push(new_compiler_diagnostic(
                db,
                &diagnostics::THE_CONTENT_MAPPER_0_FAILED_1_TIMES_AND_WILL_NOT_BE_USED,
                &[&label, &MAX_CONTENT_MAPPER_FAILURES],
            ));
        }
        true
    }
}

pub(crate) fn source_file_meta_data<'db>(
    opts: &ProgramConfig<'db>,
    resolver: &dyn Resolver<'db>,
    project_references: &ProjectReferenceFileMapperBuilder<'db>,
    file_name: &str,
) -> SourceFileMetaData {
    if opts.skip_module_resolution {
        return SourceFileMetaData {
            implied_node_format: ast::get_implied_node_format_for_file(file_name, ""),
            ..Default::default()
        };
    }

    let package_json_scope = module::ResolutionData::new_resolver(
        resolver.get_resolution_data(),
        project_references.host.as_ref(),
    )
    .get_package_scope_for_path(&tspath::get_directory_path_cow(file_name));
    let module_resolution_kind =
        opts.config.compiler_options().unwrap().get_module_resolution_kind();

    let mut package_json_type = String::new();
    let mut package_json_directory = String::new();
    if let Some(scope) = package_json_scope.filter(|s| s.exists()) {
        package_json_directory.clone_from(&scope.package_directory);
        if let Some(value) = scope.contents.as_deref().unwrap().fields.type_.get_value()
            && (!tspath::file_extension_is_one_of(
                file_name,
                &[
                    tspath::EXTENSION_MTS,
                    tspath::EXTENSION_CTS,
                    tspath::EXTENSION_MJS,
                    tspath::EXTENSION_CJS,
                ],
            ) && ModuleResolutionKind::NODE16 <= module_resolution_kind
                && module_resolution_kind <= ModuleResolutionKind::NODE_NEXT
                || file_name.contains("/node_modules/"))
        {
            package_json_type.clone_from(value);
        }
    }

    let implied_node_format = ast::get_implied_node_format_for_file(file_name, &package_json_type);
    SourceFileMetaData { package_json_type, package_json_directory, implied_node_format }
}

pub(crate) fn parse_options_for<'db>(
    host: &dyn CompilerHost<'db>,
    project_references: &ProjectReferenceFileMapperBuilder<'db>,
    normalized_file_path: &str,
    // The task's path when it is already known (`to_path(normalized_file_path)`, filesParser::start): sharing it
    // keeps one copy of the string per file.
    path: &Path,
    metadata: &SourceFileMetaData,
) -> SourceFileParseOptions {
    let path = if path.is_empty() {
        tspath::to_path(
            normalized_file_path,
            host.get_current_directory(),
            host.fs().use_case_sensitive_file_names(),
        )
    } else {
        path.clone()
    };
    let options = project_references.get_compiler_options_for_file(normalized_file_path, &path);
    SourceFileParseOptions {
        file_name: normalized_file_path.to_string(),
        path,
        external_module_indicator_options: ast::get_external_module_indicator_options(
            normalized_file_path,
            &options,
            metadata,
        ),
    }
}

// The module and type reference resolutions of one file, computed on a worker thread ahead of the sequential
// load (filesparser.rs prefetch): one entry per synthetic import, import and string-literal module augmentation (None
// for an empty name), and one per type reference directive, in source order. Resolution results do not depend on the
// order in which files are resolved (the resolver caches are keyed by name, directory, mode and redirect), so the
// sequential load consumes them exactly as if it had resolved on the spot.
pub(crate) struct PrefetchedResolutions<'db> {
    pub(crate) referenced_files: Vec<(String, Option<SourceFileFromReferenceDiagnostic>)>,
    pub(crate) imports: Vec<Option<PrefetchedImport<'db>>>,
    pub(crate) type_references:
        Vec<(P<'db, ResolvedTypeReferenceDirective<'db>>, Vec<DiagAndArgs>)>,
    // The task's path as its include reasons store it (`parseTask::reason_path`), when a prepared sub task needed one.
    pub(crate) reason_path: Option<&'db str>,
    // The file's resolutions keyed by module name and mode, inserted in import order: what the sequential load builds
    // for a file without synthetic imports, so it takes this one instead (the same hashing and insertion sequence).
    resolutions_in_file: ModeAwareCache<'db, P<'db, ResolvedModule<'db>>>,
}

impl PrefetchedResolutions<'_> {
    /// At most the number of sub tasks that loading the file adds from these resolutions.
    pub(crate) fn sub_task_bound(&self) -> usize {
        self.referenced_files.len() + self.imports.len() + self.type_references.len()
    }
}

pub(crate) struct PrefetchedImport<'db> {
    resolution: Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String>,
    // The import's resolution mode.
    mode: ResolutionMode,
    // For a resolved module that `resolved_import_sub_task` adds to the program: the sub task's fields, so the
    // sequential load only appends the task (vscode: 110k import edges; computing this there was most of it).
    pub(crate) prepared: Option<PreparedSubTask<'db>>,
}

// A sub task of an import, as `add_sub_task_normalized` would build it, computed on the worker pool from what the task
// map held when the round's prefetch started. Everything depends only on the file, its metadata, the resolution and
// the tasks that exist before the round; `data_id` is `NO_DATA` for a path first seen in this round, and the
// sequential load then looks it up again (an earlier file of the round may have added it).
pub(crate) struct PreparedSubTask<'db> {
    pub(crate) normalized_file_path: Arc<str>,
    pub(crate) path: Path,
    pub(crate) data_id: u32,
    include_reason: P<'db, FileIncludeReason<'db>>,
    increase_depth: bool,
    pub(crate) elide_on_depth: bool,
    package_id: Option<PackageSource<'db>>,
}

// The parts of the file loader that the parallel prefetch reads (the loader itself is not Sync).
pub(crate) struct PrefetchContext<'db, 'a> {
    pub(crate) opts: &'a ProgramConfig<'db>,
    pub(crate) host: &'a dyn CompilerHost<'db>,
    pub(crate) resolver: &'a dyn Resolver<'db>,
    pub(crate) project_references: &'a ProjectReferenceFileMapperBuilder<'db>,
    supported_extensions: &'a [Vec<String>],
    pub(crate) supported_extensions_with_json: &'a [Vec<String>],
    pub(crate) content_mapper_extensions: &'a [String],
    content_mapper_mu: &'a Mutex<ContentMapperBookkeeping<'db>>,
    // The tasks that exist when the round starts (read-only until its sequential load).
    pub(crate) task_data_by_path: &'a FxHashMap<Path, crate::filesparser::DataId>,
    datas: &'a [crate::filesparser::ParseTaskData<'db>],
}

impl<'db> FileLoader<'db> {
    pub(crate) fn prefetch_context(&self) -> PrefetchContext<'db, '_> {
        PrefetchContext {
            opts: &self.opts,
            host: &*self.host,
            resolver: &*self.resolver,
            project_references: &self.project_references,
            supported_extensions: &self.supported_extensions,
            supported_extensions_with_json: &self
                .supported_extensions_with_json_if_resolve_json_module,
            content_mapper_mu: &self.content_mapper_mu,
            default_library_path: &self.default_library_path,
            task_data_by_path: &self.files_parser.task_data_by_path,
            datas: &self.files_parser.datas,
        }
    }
}

impl<'db> PrefetchContext<'db, '_> {
    pub(crate) fn source_file_parser(&self) -> SourceFileParser<'db, '_> {
        SourceFileParser {
            project_references: &self.project_references.mapper,
            host: self.host,
            content_mapper_mu: self.content_mapper_mu,
        }
    }

    // Whether the project that the file belongs to loads files with its extension.
    pub(crate) fn is_supported_extension(&self, canonical_file_name: &str) -> bool {
        let config = self
            .project_references
            .mapper
            .get_content_mapper_config_for_source(&Path::from(canonical_file_name));
        if config != self.opts.config {
            let options = config.compiler_options();
            let extensions = tsoptions::get_supported_extensions(
                options.as_deref(),
                &config.content_mapper_extensions(),
            );
            let extensions = tsoptions::get_supported_extensions_with_json_if_resolve_json_module(
                options.as_deref(),
                &extensions,
            );
            return is_supported_extension(&extensions, canonical_file_name);
        }
        is_supported_extension(self.supported_extensions_with_json, canonical_file_name)
    }
}

/// What the automatic type directives (`types`, or every `@types` package) of a program resolve to.
pub(crate) struct AutomaticTypeDirectives {
    pub(crate) to_parse: Vec<ResolvedRef>,
    pub(crate) type_resolutions_in_file: ModeAwareCache<P<ResolvedTypeReferenceDirective>>,
    pub(crate) type_resolutions_trace: Vec<DiagAndArgs>,
    pub(crate) processing_diagnostics: Vec<ProcessingDiagnostic>,
}

pub(crate) fn resolve_automatic_type_directives(
    cancel: &Context,
    ctx: &PrefetchContext,
    containing_file_name: &str,
) -> AutomaticTypeDirectives {
    let mut to_parse = Vec::new();
    let mut type_resolutions_in_file = ModeAwareCache::default();
    let mut type_resolutions_trace = Vec::new();
    let mut processing_diagnostics = Vec::new();
    let automatic_type_directive_names = module::get_automatic_type_directive_names(
        &ctx.opts.config.compiler_options().unwrap(),
        ctx.host.get_current_directory(),
        ctx.host.fs(),
    );
    for name in automatic_type_directive_names {
        if cancel.is_canceled() {
            break;
        }
        // Under node16/nodenext module resolution, load `types`/ata include names as cjs resolution results by passing an `undefined` mode.
        // Under bundler module resolution, this also triggers the "import" condition to be used.
        let resolution_mode = ModuleKind::NONE;
        let (resolved, trace) = ctx.resolver.resolve_type_reference_directive(
            &name,
            containing_file_name,
            resolution_mode,
            None,
        );
        type_resolutions_in_file
            .insert(ModeAwareCacheKey::new(alloc_str(&name), resolution_mode), resolved);
        type_resolutions_trace.extend(trace);
        if resolved.is_resolved() {
            let reason = FileIncludeReason::new(FileIncludeKind::AutomaticTypeDirectiveFile(
                P::new(AutomaticTypeDirectiveFileData {
                    type_reference: name,
                    package_id: resolved.package_id,
                }),
            ));
            to_parse.push(ResolvedRef {
                file_name: std::borrow::Cow::Borrowed(resolved.resolved_file_name),
                increase_depth: resolved.is_external_library_import,
                elide_on_depth: false,
                include_reason: P::new(reason),
                package_id: package_id_ref(&resolved.get().package_id),
            });
        } else {
            let reason = FileIncludeReason::new(FileIncludeKind::AutomaticTypeDirectiveFile(
                P::new(AutomaticTypeDirectiveFileData {
                    type_reference: name.clone(),
                    package_id: tsrs_module::PackageId::default(),
                }),
            ));
            processing_diagnostics.push(ProcessingDiagnostic::explaining(
                IncludeExplainingDiagnostic {
                    file: None,
                    diagnostic_reason: Some(P::new(reason)),
                    message: &diagnostics::CANNOT_FIND_TYPE_DEFINITION_FILE_FOR_0,
                    args: vec![name],
                },
            ));
        }
    }
    AutomaticTypeDirectives {
        to_parse,
        type_resolutions_in_file,
        type_resolutions_trace,
        processing_diagnostics,
    }
}

// The lookup half of resolveTripleslashPathReference: the normalized referenced file name and the result of
// getSourceFileFromReference for it.
fn tripleslash_reference_lookup(
    ctx: &PrefetchContext<'_, '_>,
    module_name: &str,
    containing_file: &str,
) -> (String, (String, Option<SourceFileFromReferenceDiagnostic>)) {
    let normalized_file_name =
        tspath::resolve_file(&tspath::get_directory_path_cow(containing_file), module_name);
    let looked_up = source_file_from_reference(
        &ctx.opts.config.compiler_options().unwrap(),
        ctx.host.fs(),
        ctx.supported_extensions,
        ctx.supported_extensions_with_json,
        &normalized_file_name,
        module_name,
    );
    (normalized_file_name, looked_up)
}

// Even after a CLI leaf's tree is retired, parse_source_file_keep_text retains its source.
// Escaped and synthetic names can point into the tree's region instead.
fn import_cache_key<'db>(
    opts: &ProgramConfig<'db>,
    file: P<'db, SourceFile<'db>>,
    name: &'db str,
    mode: ResolutionMode,
) -> ModeAwareCacheKey<'db> {
    if opts.borrow_import_names {
        let source = file.text().as_bytes().as_ptr_range();
        let bytes = name.as_bytes().as_ptr_range();
        if source.start <= bytes.start && bytes.end <= source.end {
            return ModeAwareCacheKey::new(file.db, name, mode);
        }
    }
    ModeAwareCacheKey::new(file.db, alloc_str(file.db, name), mode)
}

// The program caches cooked module specifiers, while the resolver receives
// actual file names. Go's fs.ValidPath rejects unpaired WTF-8 surrogates.
fn resolve_import<'db>(
    db: tsrs_ast::Db<'db>,
    resolver: &dyn Resolver<'db>,
    module_name: &str,
    file_name: &str,
    mode: ResolutionMode,
    redirect: Option<&dyn module::ResolvedProjectReference<'db>>,
) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
    let bytes = tsrs_core::stringutil::js_string_as_wtf8(module_name);
    let name = match &bytes {
        std::borrow::Cow::Borrowed(_) => module_name,
        std::borrow::Cow::Owned(value) => {
            let Ok(name) = std::str::from_utf8(value) else {
                return Ok((P::new(db, ResolvedModule::default()), Vec::new()));
            };
            name
        }
    };
    resolver.resolve_module_name(name, file_name, mode, redirect)
}

/// A file with at least this many imports resolves them on the worker pool, `RESOLVE_CHUNK` at a time. One worker
/// resolving a barrel file alone held up every file behind it: `mui-icons-material/lib/index.mjs` re-exports 10,750
/// modules, each a few file system probes (notes/perf-barrel-resolution.md).
const PARALLEL_RESOLVE_IMPORTS: usize = 512;
const RESOLVE_CHUNK: usize = 32;

// None once `cancel` is cancelled: Go checks the context before each module name (fileloader.go:885) and the partial
// resolutions would not match the file's imports, so the sequential load, which stops too, takes over.
pub(crate) fn prefetch_resolutions<'db>(
    cancel: &Context,
    ctx: &PrefetchContext<'db, '_>,
    file: P<'db, SourceFile<'db>>,
    meta: &SourceFileMetaData,
) -> Option<PrefetchedResolutions<'db>> {
    if cancel.is_canceled() {
        return None;
    }
    let (opts, resolver, project_references) = (ctx.opts, ctx.resolver, ctx.project_references);
    let compiler_options = opts.config.compiler_options().unwrap();
    let (redirect, file_name) =
        project_references.get_redirect_for_resolution(file.file_name(), file.path());
    let redirect =
        redirect.as_deref().map(crate::projectreferencefilemapper::as_resolved_project_reference);
    let options_for_file = module::get_compiler_options_with_redirect(compiler_options, redirect);
    let mut referenced_files = Vec::new();
    let mut type_references = Vec::new();
    if !compiler_options.no_resolve.is_true() && !opts.skip_module_resolution {
        referenced_files.extend(
            file.referenced_files()
                .iter()
                .map(|ref_| tripleslash_reference_lookup(ctx, &ref_.file_name, file.file_name()).1),
        );
        type_references.extend(file.type_reference_directives().iter().map(|ref_| {
            let resolution_mode =
                get_mode_for_type_reference_directive_in_file(*ref_, file, meta, &options_for_file);
            resolver.resolve_type_reference_directive(
                &ref_.file_name,
                &file_name,
                resolution_mode,
                redirect,
            )
        }));
    }
    let mut imports = Vec::new();
    let mut resolutions_in_file: ModeAwareCache<'db, P<'db, ResolvedModule<'db>>> =
        ModeAwareCache::default();
    let mut reason_path: Option<&'db str> = None;
    if !opts.skip_module_resolution {
        let imports_of_file = file.imports();
        imports.reserve_exact(imports_of_file.len());
        let augmentations = file
            .module_augmentations
            .get()
            .iter()
            .copied()
            .filter(|imp| imp.kind() == Kind::StringLiteral);
        for (import_index, entry) in
            imports_of_file.iter().copied().chain(augmentations).enumerate()
        {
            if cancel.is_canceled() {
                return None;
            }
            let module_name = entry.text();
            if module_name.is_empty() || entry.parent().is_some_and(ast::is_source_phase_import) {
                return None;
            }
            let mode = get_mode_for_usage_location(
                get_module_format_file_name(&file),
                meta,
                entry,
                Some(&options_for_file),
            );
            // A module declared in this file resolves locally, even if a package with the same name exists.
            if file.ambient_module_names().contains(&module_name) {
                let resolved_module = P::new(file.db, ResolvedModule::default());
                resolutions_in_file
                    .insert(import_cache_key(opts, file, module_name, mode), resolved_module);
                let trace = if options_for_file.trace_resolution.is_true() {
                    vec![DiagAndArgs {
                        message: &diagnostics::MODULE_0_WAS_RESOLVED_AS_LOCALLY_DECLARED_AMBIENT_MODULE_IN_FILE_1,
                        args: vec![module_name.to_string(), file.file_name().to_string()],
                    }]
                } else {
                    Vec::new()
                };
                return Some(PrefetchedImport {
                    resolution: Ok((P::new(ResolvedModule::default()), trace)),
                    mode,
                    prepared: None,
                });
            }
            let resolution =
                resolve_import(file.db, resolver, module_name, &file_name, mode, redirect);
            // As resolve_imports_and_module_augmentations inserts them, in the same order (a failed resolution gets a
            // default module).
            let resolved_module = match &resolution {
                Ok((resolved, _)) => *resolved,
                Err(_) => P::new(file.db, ResolvedModule::default()),
            };
            resolutions_in_file
                .insert(import_cache_key(opts, file, module_name, mode), resolved_module);
            let mut prepared = None;
            if let Ok((resolved, _)) = &resolution
                && resolved.is_resolved()
            {
                let (should_add_file, is_js_file_from_node_modules) = resolved_import_sub_task(
                    project_references,
                    ctx.host,
                    &options_for_file,
                    file,
                    module_name,
                    import_index,
                    resolved,
                );
                if should_add_file {
                    let reason_path = *reason_path
                        .get_or_insert_with(|| tsrs_core::alloc_str(file.db, file.path().as_str()));
                    let include_reason = FileIncludeReason::new_referenced(
                        file.db,
                        ReferenceKind::Import,
                        reason_path,
                        import_index,
                        synthetic,
                    );
                    prepared = Some(prepare_sub_task(
                        ctx,
                        *resolved,
                        include_reason,
                        is_js_file_from_node_modules,
                    ));
                }
            }
            Some(PrefetchedImport { resolution, mode, prepared })
        };
        imports.reserve_exact(entries.len());
        if entries.len() < PARALLEL_RESOLVE_IMPORTS {
            for (index, &entry) in entries.iter().enumerate() {
                if cancel.is_canceled() {
                    return None;
                }
                imports.push(prefetch_import(index, entry));
            }
        } else {
            // The caller runs on the worker pool, so this uses the same threads.
            // While this thread waits for the chunks, it can run jobs of other programs (`tsc -b` with several builders).
            // What they allocate outside a region of their own must not land in this program's loader region, which is
            // freed with it.
            let _outside = tsrs_core::arena::enter_thread_arena();
            let chunks: Option<Vec<Vec<Option<PrefetchedImport>>>> = entries
                .par_chunks(RESOLVE_CHUNK)
                .enumerate()
                .map(|(chunk_index, chunk)| {
                    let _regions = crate::programregions::enter(opts.regions.as_deref());
                    let first = chunk_index * RESOLVE_CHUNK;
                    let mut resolved = Vec::with_capacity(chunk.len());
                    for (i, &entry) in chunk.iter().enumerate() {
                        if cancel.is_canceled() {
                            return None;
                        }
                        resolved.push(prefetch_import(first + i, entry));
                    }
                    Some(resolved)
                })
                .collect();
            imports.extend(chunks?.into_iter().flatten());
        }
        // As resolve_imports_and_module_augmentations inserts them, in the same order (a failed resolution gets a
        // default module).
        for (&(entry, _), import) in entries.iter().zip(&imports) {
            let Some(import) = import else { continue };
            let resolved_module = match &import.resolution {
                Ok((resolved, _)) => *resolved,
                Err(_) => P::new(ResolvedModule::default()),
            };
            resolutions_in_file
                .insert(import_cache_key(opts, file, entry.text(), import.mode), resolved_module);
        }
    }
    Some(PrefetchedResolutions {
        referenced_files,
        synthetic_imports,
        imports,
        type_references,
        reason_path: reason_path.into_inner(),
        resolutions_in_file,
    })
}

// The sub task for a resolved import (what `add_sub_task_normalized` builds), from the tasks known before the round.
fn prepare_sub_task<'db>(
    ctx: &PrefetchContext<'db, '_>,
    resolved: P<'db, ResolvedModule<'db>>,
    include_reason: P<'db, FileIncludeReason<'db>>,
    elide_on_depth: bool,
) -> PreparedSubTask<'db> {
    // A hit needs neither a new path nor a copy of the file name. Preserve
    // the original casing even when the canonical key is shared.
    let name = tspath::normalize_path_cow(resolved.resolved_file_name);
    let key = tspath::to_path_cow(
        &name,
        ctx.host.get_current_directory(),
        ctx.host.fs().use_case_sensitive_file_names(),
    );
    let (path, normalized_file_path, data_id) =
        if let Some((path, &data)) = ctx.task_data_by_path.get_key_value(key.as_ref()) {
            let name = ctx.datas[data]
                .tasks
                .get_key_value(&name)
                .map_or_else(|| Arc::from(name.as_ref()), |(known, _)| Arc::clone(known));
            (path.clone(), name, data as u32)
        } else {
            let path = Path::from(key.as_ref());
            let name = if key == name { Arc::clone(&path.0) } else { Arc::from(name.as_ref()) };
            (path, name, crate::filesparser::NO_DATA)
        };
    PreparedSubTask {
        normalized_file_path,
        path,
        data_id,
        include_reason,
        increase_depth: resolved.is_external_library_import,
        elide_on_depth,
        package_id: PackageSource::Module(resolved).nonempty(),
    }
}

impl<'db> FileLoader<'db> {
    pub(crate) fn is_supported_extension(&self, canonical_file_name: &str) -> bool {
        let config = self
            .project_references
            .mapper
            .get_content_mapper_config_for_source(canonical_file_name);
        if *config != self.opts.config {
            let options = config.compiler_options();
            let extensions = tsoptions::get_supported_extensions(
                options.as_deref(),
                &config.content_mapper_extensions(),
            );
            let extensions = tsoptions::get_supported_extensions_with_json_if_resolve_json_module(
                options.as_deref(),
                &extensions,
            );
            return is_supported_extension(&extensions, canonical_file_name);
        }
        is_supported_extension(
            &self.supported_extensions_with_json_if_resolve_json_module,
            canonical_file_name,
        )
    }

    // `prefetched` is the lookup computed ahead by the prefetch (tripleslash_reference_lookup), if any.
    pub(crate) fn resolve_tripleslash_path_reference(
        &self,
        module_name: &str,
        containing_file: &str,
        index: usize,
        prefetched: Option<(String, Option<SourceFileFromReferenceDiagnostic>)>,
    ) -> Result<ResolvedRef<'db>, ProcessingDiagnostic<'db>> {
        let containing_path = self.to_path(containing_file);
        let include_reason = FileIncludeReason::new_referenced(
            self.db,
            ReferenceKind::ReferenceFile,
            tsrs_core::alloc_str(self.db, containing_path.as_str()),
            Some(index),
            SyntheticImportKind::None,
        );

        let (resolved_file_name, diagnostic) = match prefetched {
            Some(looked_up) => looked_up,
            None => {
                tripleslash_reference_lookup(&self.prefetch_context(), module_name, containing_file)
                    .1
            }
        };
        if let Some(diagnostic) = diagnostic {
            return Err(ProcessingDiagnostic::explaining(IncludeExplainingDiagnostic {
                file: None,
                diagnostic_reason: Some(include_reason),
                message: diagnostic.message,
                args: diagnostic.args,
            }));
        }
        // Go compares the paths after every successful lookup, including a name that got its extension from the
        // supported-extensions loop.
        if self.to_path(&resolved_file_name) == containing_path {
            return Err(ProcessingDiagnostic::explaining(IncludeExplainingDiagnostic {
                file: None,
                diagnostic_reason: Some(include_reason),
                message: &diagnostics::A_FILE_CANNOT_HAVE_A_REFERENCE_TO_ITSELF,
                args: vec![],
            }));
        }

        Ok(ResolvedRef {
            file_name: std::borrow::Cow::Owned(resolved_file_name),
            increase_depth: false,
            elide_on_depth: false,
            include_reason,
            package_id: None,
        })
    }

    pub(crate) fn resolve_type_reference_directives(&mut self, ctx: &Context, t: TaskId) {
        let file = self.tasks[t].file.unwrap();
        let type_reference_directives = file.type_reference_directives();
        if type_reference_directives.is_empty() {
            return;
        }
        let meta = self.tasks[t].metadata();
        let task_path = self.tasks[t].reason_path(self.db);
        let mut prefetched = self.tasks[t]
            .data()
            .prefetched_resolutions
            .as_mut()
            .map(|p| std::mem::take(&mut p.type_references).into_iter());

        let mut type_resolutions_in_file = ModeAwareCache::default();
        let mut type_resolutions_trace = Vec::new();
        for (index, ref_) in type_reference_directives.iter().enumerate() {
            if ctx.is_canceled() {
                break;
            }
            let (redirect, file_name) =
                self.project_references.get_redirect_for_resolution(file.file_name(), file.path());
            let redirect = redirect
                .as_deref()
                .map(crate::projectreferencefilemapper::as_resolved_project_reference);
            let resolution_mode = get_mode_for_type_reference_directive_in_file(
                *ref_,
                file,
                &meta,
                &module::get_compiler_options_with_redirect(
                    self.opts.config.compiler_options().unwrap(),
                    redirect,
                ),
            );
            let (resolved, trace) = match prefetched.as_mut() {
                Some(prefetched) => {
                    prefetched.next().expect("prefetched type reference resolution")
                }
                None => self.resolver.resolve_type_reference_directive(
                    &ref_.file_name,
                    &file_name,
                    resolution_mode,
                    redirect,
                ),
            };
            type_resolutions_in_file.insert(
                ModeAwareCacheKey::new(
                    self.db,
                    alloc_str(self.db, &ref_.file_name),
                    resolution_mode,
                ),
                resolved,
            );
            let include_reason = FileIncludeReason::new_referenced(
                self.db,
                ReferenceKind::TypeReferenceDirective,
                task_path,
                Some(index),
                SyntheticImportKind::None,
            );
            type_resolutions_trace.extend(trace);

            if resolved.is_resolved() {
                self.add_sub_task(
                    t,
                    &ResolvedRef {
                        file_name: std::borrow::Cow::Borrowed(resolved.resolved_file_name),
                        increase_depth: resolved.is_external_library_import,
                        elide_on_depth: false,
                        include_reason,
                        package_id: PackageSource::Directive(resolved).nonempty(),
                    },
                    None,
                );
            } else {
                self.tasks[t]
                    .data()
                    .processing_diagnostics
                    .push(ProcessingDiagnostic::unknown_reference(include_reason));
            }
        }

        let data = self.tasks[t].data();
        data.type_resolutions_in_file = type_resolutions_in_file;
        data.type_resolutions_trace = type_resolutions_trace;
    }

    pub(crate) fn resolve_imports_and_module_augmentations(&mut self, ctx: &Context, t: TaskId) {
        let data = self.tasks[t].data();
        if let Some(prefetched) = data.prefetched_resolutions.take() {
            // Only the sub tasks and the first resolution error remain.
            data.import_helpers_import_specifier = prefetched.synthetic_imports.helpers;
            data.jsx_runtime_import_specifier = prefetched.synthetic_imports.jsx_runtime;
            data.resolutions_in_file = prefetched.resolutions_in_file;
            let mut resolutions_trace = Vec::new();
            for import in prefetched.imports.into_iter().flatten() {
                match import.resolution {
                    Ok((_, trace)) => resolutions_trace.extend(trace),
                    Err(err) => {
                        if self.module_resolution_error.is_none() {
                            self.module_resolution_error = Some(err);
                        }
                    }
                }
                if let Some(prepared) = import.prepared {
                    self.add_prepared_sub_task(t, prepared);
                }
            }
            self.tasks[t].data().resolutions_trace = resolutions_trace;
            return;
        }

        // Not prefetched (`--singleThreaded`, `--traceResolution` or a round of one file). Keep the loop in sync with
        // prefetch_resolutions.
        let file = self.tasks[t].file.unwrap();

        let imports = file.imports();
        let mut helpers = None;
        let mut jsx_runtime = None;

        let is_java_script_file = ast::is_source_file_js(file);
        let is_external_module_file = ast::is_external_module(file);

        let (redirect, file_name) =
            self.project_references.get_redirect_for_resolution(file.file_name(), file.path());
        let redirect = redirect
            .as_deref()
            .map(crate::projectreferencefilemapper::as_resolved_project_reference);
        let options_for_file = module::get_compiler_options_with_redirect(
            self.opts.config.compiler_options().unwrap(),
            redirect,
        );
        if (is_java_script_file
            || (!file.is_declaration_file.get()
                && (options_for_file.get_isolated_modules() || is_external_module_file)))
            && options_for_file.import_helpers.is_true()
        {
            let specifier = self.create_synthetic_import(EXTERNAL_HELPERS_MODULE_NAME_TEXT, file);
            helpers = Some(specifier);
            self.tasks[t].data().import_helpers_import_specifier = Some(specifier);
        }

        if is_java_script_file || file.script_kind.get() == tsrs_core::ScriptKind::TSX {
            let jsx_import = ast::get_jsx_runtime_import(
                &ast::get_jsx_implicit_import_base(&options_for_file, Some(file)),
                &options_for_file,
            );
            if !jsx_import.is_empty() {
                let specifier = self.create_synthetic_import(&jsx_import, file);
                jsx_runtime = Some(specifier);
                self.tasks[t].data().jsx_runtime_import_specifier =
                    Some(self.db.record(JsxRuntimeImportSpecifier {
                        module_reference: jsx_import,
                        specifier,
                    }));
            }
        }

        if self.opts.skip_module_resolution {
            return;
        }

        // Synthetic entries precede the imports. A prefetch without them
        // needs only the first name to tell whether there is work to do.
        let imports_start = usize::from(helpers.is_some()) + usize::from(jsx_runtime.is_some());
        let mut module_names = helpers
            .into_iter()
            .chain(jsx_runtime)
            .chain(imports.iter().copied())
            .chain(
                file.module_augmentations
                    .get()
                    .iter()
                    .copied()
                    .filter(|imp| imp.kind() == Kind::StringLiteral),
            )
            .peekable();

        if module_names.peek().is_some() {
            let mut resolutions_in_file: ModeAwareCache<'db, P<'db, ResolvedModule<'db>>> =
                ModeAwareCache::default();
            let mut resolutions_trace = Vec::new();
            let meta = self.tasks[t].metadata();

            for (index, entry) in module_names.enumerate() {
                if ctx.is_canceled() {
                    break;
                }
                let module_name = entry.text();
                if module_name.is_empty() || entry.parent().is_some_and(ast::is_source_phase_import)
                {
                    continue;
                }

                let (resolution, mode, prepared) = if let Some(prefetched) = prefetched_resolution {
                    (prefetched.resolution, prefetched.mode, Some(prefetched.prepared))
                } else {
                    let mode = get_mode_for_usage_location(
                        get_module_format_file_name(&file),
                        meta.as_ref().expect("metadata"),
                        entry,
                        Some(&options_for_file),
                    );
                    // Keep this path in sync with prefetch_resolutions: traced and synthetic imports bypass it.
                    if file.ambient_module_names().contains(&module_name) {
                        let trace = if options_for_file.trace_resolution.is_true() {
                            vec![DiagAndArgs {
                                message: &diagnostics::MODULE_0_WAS_RESOLVED_AS_LOCALLY_DECLARED_AMBIENT_MODULE_IN_FILE_1,
                                args: vec![module_name.to_string(), file.file_name().to_string()],
                            }]
                        } else {
                            Vec::new()
                        };
                        let resolved_module = P::new(self.db, ResolvedModule::default());
                        resolutions_in_file.insert(
                            import_cache_key(&self.opts, file, module_name, mode),
                            resolved_module,
                        );
                        resolutions_trace.extend(trace);
                        continue;
                    }
                    (
                        resolve_import(
                            self.db,
                            &*self.resolver,
                            module_name,
                            &file_name,
                            mode,
                            redirect,
                        ),
                        mode,
                        None,
                    )
                };
                let (resolved_module, trace) = match resolution {
                    Ok((resolved_module, trace)) => (resolved_module, trace),
                    Err(err) => {
                        if self.module_resolution_error.is_none() {
                            self.module_resolution_error = Some(err);
                        }
                        (P::new(self.db, ResolvedModule::default()), Vec::new())
                    }
                };
                resolutions_in_file
                    .insert(import_cache_key(&self.opts, file, module_name, mode), resolved_module);
                resolutions_trace.extend(trace);

                if !resolved_module.is_resolved() {
                    continue;
                }

                let import_index = index.checked_sub(imports_start);
                let (should_add_file, is_js_file_from_node_modules) = resolved_import_sub_task(
                    &self.project_references,
                    &*self.host,
                    &options_for_file,
                    file,
                    module_name,
                    import_index,
                    &resolved_module,
                );
                if should_add_file {
                    let include_reason = FileIncludeReason::new_referenced(
                        ReferenceKind::Import,
                        self.tasks[t].reason_path(),
                        import_index,
                        synthetic,
                    );
                    self.add_sub_task_normalized(
                        t,
                        &ResolvedRef {
                            file_name: std::borrow::Cow::Borrowed(
                                resolved_module.resolved_file_name,
                            ),
                            increase_depth: resolved_module.is_external_library_import,
                            elide_on_depth: is_js_file_from_node_modules,
                            include_reason,
                            package_id: package_id_ref(&resolved_module.get().package_id),
                        },
                        None,
                        None,
                    );
                    if should_add_file {
                        let mut synthetic = SyntheticImportKind::None;
                        if import_index.is_none() {
                            synthetic = if self.tasks[t].data().import_helpers_import_specifier
                                == Some(entry)
                            {
                                SyntheticImportKind::Helpers
                            } else {
                                SyntheticImportKind::JSXRuntime
                            };
                        }
                        let include_reason = FileIncludeReason::new_referenced(
                            self.db,
                            ReferenceKind::Import,
                            self.tasks[t].reason_path(self.db),
                            import_index,
                            synthetic,
                        );
                        self.add_sub_task_normalized(
                            t,
                            &ResolvedRef {
                                file_name: std::borrow::Cow::Borrowed(resolved_file_name),
                                increase_depth: resolved_module.is_external_library_import,
                                elide_on_depth: is_js_file_from_node_modules,
                                include_reason,
                                package_id: PackageSource::Module(resolved_module).nonempty(),
                            },
                            None,
                            None,
                        );
                    }
                    continue;
                };
                if let Some(prepared) = prepared {
                    self.add_prepared_sub_task(t, prepared);
                }
            }

            let data = self.tasks[t].data();
            data.resolutions_in_file = resolutions_in_file;
            data.resolutions_trace = resolutions_trace;
        }
    }

    fn create_synthetic_import(
        &self,
        text: &str,
        file: P<'db, SourceFile<'db>>,
    ) -> P<'db, Node<'db>> {
        new_synthetic_import(&self.factory, text, file)
    }

    pub(crate) fn path_for_lib_file(&mut self, name: &str) -> P<'db, LibFile> {
        if let Some(cached) = self.path_for_lib_file_cache.get(name) {
            return *cached;
        }

        let mut path = tspath::combine_paths(&self.default_library_path, &[name]);
        let mut replaced = false;
        if !self.opts.skip_module_resolution
            && self.opts.config.compiler_options().unwrap().lib_replacement.is_true()
            && name != "lib.d.ts"
        {
            let library_name = get_library_name_from_lib_file_name(name);
            let resolve_from = get_inferred_library_name_resolve_from(
                &self.opts.config.compiler_options().unwrap(),
                self.host.get_current_directory(),
                name,
            );
            let (resolution, trace) = self.resolve_library(&library_name, &resolve_from);
            if let Some(resolution) = resolution.filter(|r| r.is_resolved()) {
                path = resolution.resolved_file_name.to_string();
                replaced = true;
            }
            let key = self.to_path(&resolve_from);
            self.path_for_lib_file_resolutions.entry(key).or_insert(LibResolution {
                library_name,
                resolution,
                trace,
            });
        }

        let lib_file = P::new_owned(self.db, LibFile { name: name.to_string(), path, replaced });
        *self.path_for_lib_file_cache.entry(name.to_string()).or_insert(lib_file)
    }

    fn resolve_library(
        &mut self,
        library_name: &str,
        resolve_from: &str,
    ) -> (Option<P<'db, ResolvedModule<'db>>>, Vec<DiagAndArgs>) {
        match self.resolver.resolve_module_name(
            library_name,
            resolve_from,
            ModuleKind::COMMON_JS,
            None,
        ) {
            Ok((resolved, trace)) => (Some(resolved), trace),
            Err(err) => {
                if self.module_resolution_error.is_none() {
                    self.module_resolution_error = Some(err);
                }
                (None, Vec::new())
            }
        }
    }

    pub(crate) fn add_sub_task(
        &mut self,
        t: TaskId,
        ref_: &ResolvedRef<'db>,
        lib_file: Option<P<'db, LibFile>>,
    ) {
        self.add_sub_task_normalized(t, ref_, lib_file, None);
    }

    // Appends a sub task the prefetch prepared (`prepare_sub_task`). A path the prefetch did not know may have got a task
    // from an earlier file of the round: share its strings then, as `add_sub_task_normalized` does.
    fn add_prepared_sub_task(&mut self, t: TaskId, prepared: PreparedSubTask<'db>) {
        let mut sub_task = ParseTask::with_path(prepared.normalized_file_path, prepared.path);
        sub_task.data_id = prepared.data_id;
        if sub_task.data_id == crate::filesparser::NO_DATA
            && let Some((known_path, &data)) =
                self.files_parser.task_data_by_path.get_key_value(&sub_task.path)
        {
            sub_task.path = known_path.clone();
            if let Some((name, _)) =
                self.files_parser.datas[data].tasks.get_key_value(&sub_task.normalized_file_path)
            {
                sub_task.normalized_file_path = Arc::clone(name);
            }
            sub_task.data_id = data as u32;
        }
        sub_task.increase_depth = prepared.increase_depth;
        sub_task.elide_on_depth = prepared.elide_on_depth;
        sub_task.include_reason = Some(prepared.include_reason);
        sub_task.package_id = prepared.package_id;
        let id = self.new_task(sub_task);
        self.tasks[t].sub_tasks.push(id);
    }

    // `normalized` is the normalized file name and path of `ref_.file_name` when the caller already has them.
    fn add_sub_task_normalized(
        &mut self,
        t: TaskId,
        ref_: &ResolvedRef<'db>,
        lib_file: Option<P<'db, LibFile>>,
        normalized: Option<(String, Path)>,
    ) {
        let (normalized_file_path, mut path) = normalized.unwrap_or_else(|| {
            let normalized_file_path = tspath::normalize_path(&ref_.file_name);
            let path = self.to_path(&normalized_file_path);
            (normalized_file_path, path)
        });
        // A reference to a file that already has a task shares that task's strings (one copy per file name, as Go's
        // strings are shared); the values are equal either way.
        let mut shared_name: Option<std::sync::Arc<str>> = None;
        let mut data_id = crate::filesparser::NO_DATA;
        if let Some((known_path, &data)) = self.files_parser.task_data_by_path.get_key_value(&path)
        {
            path = known_path.clone();
            shared_name = self.files_parser.datas[data]
                .tasks
                .get_key_value(&normalized_file_path)
                .map(|(name, _)| Arc::clone(name));
            data_id = data as u32;
        }
        let mut sub_task = match shared_name {
            Some(name) => ParseTask::with_path(name, path),
            None => ParseTask::with_path(normalized_file_path, path),
        };
        sub_task.data_id = data_id;
        sub_task.lib_file = lib_file;
        sub_task.increase_depth = ref_.increase_depth;
        sub_task.elide_on_depth = ref_.elide_on_depth;
        sub_task.include_reason = Some(ref_.include_reason);
        sub_task.package_id = ref_.package_id;
        let id = self.new_task(sub_task);
        self.tasks[t].sub_tasks.push(id);
    }
}

// fileloader.go newSyntheticImport
pub(crate) fn new_synthetic_import<'db>(
    factory: &NodeFactory<'db>,
    text: &str,
    file: P<'db, SourceFile<'db>>,
) -> P<'db, Node<'db>> {
    let module_reference =
        factory.new_string_literal(tsrs_core::alloc_str(factory.db, text), TokenFlags::None);
    let import_decl = factory.new_import_declaration(None, None, module_reference, None);
    module_reference.set_parent(Some(import_decl));
    import_decl.set_parent(Some(file.as_node()));
    module_reference
}

// The part of resolveImportsAndModuleAugmentations that decides whether the file a resolved import names is added
// to the program, and whether that sub task is elided past maxNodeModuleJsDepth (`isJsFileFromNodeModules`).
// The speculative parse (filesParser::prefetch) asks the same question.
fn resolved_import_sub_task<'db>(
    project_references: &ProjectReferenceFileMapperBuilder<'db>,
    host: &dyn CompilerHost<'db>,
    options_for_file: &CompilerOptions,
    file: P<'db, SourceFile<'db>>,
    module_name: &str,
    import_index: Option<usize>,
    resolved_module: &ResolvedModule<'db>,
) -> (bool, bool) {
    let imports = file.imports();
    let resolved_file_name = resolved_module.resolved_file_name;
    let is_from_node_modules_search = resolved_module.is_external_library_import;
    // Don't treat redirected files as JS files.
    let is_js_file = !resolved_module.resolved_using_extra_extensions
        && !tspath::file_extension_is_one_of(
            resolved_file_name,
            tspath::SUPPORTED_TS_EXTENSIONS_WITH_JSON_FLAT,
        )
        && project_references
            .get_redirect_parsed_command_line_for_resolution(
                resolved_file_name,
                &tspath::to_path(
                    resolved_file_name,
                    host.get_current_directory(),
                    host.fs().use_case_sensitive_file_names(),
                ),
            )
            .is_none();
    let is_js_file_from_node_modules =
        is_from_node_modules_search && is_js_file && resolved_file_name.contains("/node_modules/");

    // add file to program only if:
    // - resolution was successful
    // - noResolve is falsy
    // - module name comes from the list of imports
    // - it's not a top level JavaScript module that exceeded the search max

    let should_add_file = !module_name.is_empty()
        && module::get_resolution_diagnostic(options_for_file, resolved_module, file).is_none()
        && !options_for_file.no_resolve.is_true()
        && (!is_js_file || options_for_file.get_allow_js())
        && import_index.is_none_or(|import_index| {
            import_index < imports.len()
                && (ast::is_in_js_file(imports[import_index])
                    || !imports[import_index].flags().intersects(NodeFlags::JSDoc))
        });
    (should_add_file, is_js_file_from_node_modules)
}

// fileLoader.getSourceFileFromReference.
fn source_file_from_reference(
    options: &CompilerOptions,
    fs: &dyn tsrs_vfs::FS,
    supported_extensions: &[Vec<String>],
    supported_extensions_with_json: &[Vec<String>],
    file_name: &str,
    reference_text: &str,
) -> (String, Option<SourceFileFromReferenceDiagnostic>) {
    let allow_non_ts_extensions = options.allow_non_ts_extensions.is_true();
    let diagnostic_file_name = tspath::normalize_slashes(reference_text);
    if tspath::is_network_path(file_name) {
        return (
            String::new(),
            Some(SourceFileFromReferenceDiagnostic {
                message: &diagnostics::NETWORK_PATH_0_IS_NOT_SUPPORTED,
                args: vec![diagnostic_file_name],
            }),
        );
    }
    if tspath::has_extension(file_name) {
        let canonical_file_name =
            tspath::get_canonical_file_name(file_name, fs.use_case_sensitive_file_names());
        if !allow_non_ts_extensions
            && !is_supported_extension(supported_extensions_with_json, &canonical_file_name)
        {
            if tspath::has_js_file_extension(&canonical_file_name) {
                return (
                    String::new(),
                    Some(SourceFileFromReferenceDiagnostic {
                        message: &diagnostics::FILE_0_IS_A_JAVA_SCRIPT_FILE_DID_YOU_MEAN_TO_ENABLE_THE_ALLOW_JS_OPTION,
                        args: vec![diagnostic_file_name],
                    }),
                );
            }
            return (
                String::new(),
                Some(SourceFileFromReferenceDiagnostic {
                    message: &diagnostics::FILE_0_HAS_AN_UNSUPPORTED_EXTENSION_THE_ONLY_SUPPORTED_EXTENSIONS_ARE_1,
                    args: vec![diagnostic_file_name, supported_extensions_display(supported_extensions)],
                }),
            );
        }

        if !fs.file_exists(file_name) {
            return (
                String::new(),
                Some(SourceFileFromReferenceDiagnostic {
                    message: &diagnostics::FILE_0_NOT_FOUND,
                    args: vec![diagnostic_file_name],
                }),
            );
        }
        return (file_name.to_string(), None);
    }

    if allow_non_ts_extensions && fs.file_exists(file_name) {
        return (file_name.to_string(), None);
    }

    if allow_non_ts_extensions {
        return (
            String::new(),
            Some(SourceFileFromReferenceDiagnostic {
                message: &diagnostics::FILE_0_NOT_FOUND,
                args: vec![diagnostic_file_name],
            }),
        );
    }

    if let Some(result) = supported_extensions[0].iter().find_map(|ext| {
        let candidate = format!("{file_name}{ext}");
        if fs.file_exists(&candidate) {
            return Some((candidate, None));
        }

        None
    }) {
        return result;
    }

    (
        String::new(),
        Some(SourceFileFromReferenceDiagnostic {
            message: &diagnostics::COULD_NOT_RESOLVE_THE_PATH_0_WITH_THE_EXTENSIONS_COLON_1,
            args: vec![diagnostic_file_name, supported_extensions_display(supported_extensions)],
        }),
    )
}

fn is_supported_extension(
    supported_extensions_with_json: &[Vec<String>],
    canonical_file_name: &str,
) -> bool {
    supported_extensions_with_json
        .iter()
        .flatten()
        .any(|extension| tspath::file_extension_is(canonical_file_name, extension))
}

fn supported_extensions_display(supported_extensions: &[Vec<String>]) -> String {
    let flat: Vec<&str> =
        supported_extensions.iter().flatten().map(std::string::String::as_str).collect();
    format!("'{}'", flat.join("', '"))
}

pub(crate) const EXTERNAL_HELPERS_MODULE_NAME_TEXT: &str = "tslib"; // TODO(jakebailey): dedupe

fn get_library_name_from_lib_file_name(lib_file_name: &str) -> String {
    // Support resolving to lib.dom.d.ts -> @typescript/lib-dom, and
    //                      lib.dom.iterable.d.ts -> @typescript/lib-dom/iterable
    //                      lib.es2015.symbol.wellknown.d.ts -> @typescript/lib-es2015/symbol-wellknown
    let components: Vec<&str> = lib_file_name.split('.').collect();
    let mut path = String::from("@typescript/lib-");
    if components.len() > 1 {
        path.push_str(components[1]);
    }
    let mut i = 2;
    while i < components.len() && !components[i].is_empty() && components[i] != "d" {
        if i == 2 {
            path.push('/');
        } else {
            path.push('-');
        }
        path.push_str(components[i]);
        i += 1;
    }
    path
}

fn get_inferred_library_name_resolve_from(
    options: &CompilerOptions,
    current_directory: &str,
    lib_file_name: &str,
) -> String {
    let containing_directory = if options.config_file_path.is_empty() {
        current_directory.to_string()
    } else {
        tspath::get_directory_path(&options.config_file_path)
    };
    tspath::combine_paths(
        &containing_directory,
        &[&format!("__lib_node_modules_lookup_{lib_file_name}__.ts")],
    )
}

fn get_mode_for_type_reference_directive_in_file<'db>(
    ref_: P<'db, FileReference>,
    file: P<'db, SourceFile<'db>>,
    meta: &SourceFileMetaData,
    options: &CompilerOptions,
) -> ResolutionMode {
    if ref_.resolution_mode == ModuleKind::NONE {
        get_default_resolution_mode_for_file(get_module_format_file_name(&file), meta, options)
    } else {
        ref_.resolution_mode
    }
}

// fileloader.go:1036 (Go takes any `ast.HasFileName` and checks for a source file; every caller here has one.)
pub(crate) fn get_module_format_file_name<'s>(file: &'s SourceFile<'_>) -> &'s str {
    let virtual_file_name = file.virtual_file_name();
    if !virtual_file_name.is_empty() {
        return virtual_file_name;
    }
    file.file_name()
}

pub(crate) fn get_default_resolution_mode_for_file(
    file_name: &str,
    meta: &SourceFileMetaData,
    options: &CompilerOptions,
) -> ResolutionMode {
    if import_syntax_affects_module_resolution(options) {
        ast::get_implied_node_format_for_emit_worker(
            file_name,
            options.get_emit_module_kind(),
            meta,
        )
    } else {
        ModuleKind::NONE
    }
}

pub(crate) fn get_mode_for_usage_location<'db>(
    file_name: &str,
    meta: &SourceFileMetaData,
    usage: P<'db, Node<'db>>,
    options: Option<&CompilerOptions>,
) -> ResolutionMode {
    let parent = usage.parent().unwrap();
    if ast::is_import_declaration(parent)
        || parent.kind() == Kind::JSImportDeclaration
        || ast::is_export_declaration(parent)
        || ast::is_jsdoc_import_tag(parent)
    {
        let is_type_only = ast::is_exclusively_type_only_import_or_export(parent);
        if is_type_only {
            let attributes = match parent.kind() {
                Kind::ImportDeclaration | Kind::JSImportDeclaration => {
                    parent.as_import_declaration().attributes()
                }
                Kind::ExportDeclaration => parent.as_export_declaration().attributes,
                Kind::JSDocImportTag => parent.as_jsdoc_import_tag().attributes,
                _ => None,
            };
            if let Some(override_) = ast::get_resolution_mode_override(attributes, None) {
                return override_;
            }
        }
    }
    if ast::is_literal_type_node(parent)
        && ast::is_import_type_node(parent.parent().unwrap())
        && let Some(override_) = ast::get_resolution_mode_override(
            parent.parent().unwrap().as_import_type_node().attributes,
            None,
        )
    {
        return override_;
    }

    if let Some(options) = options
        && import_syntax_affects_module_resolution(options)
    {
        return get_emit_syntax_for_usage_location_worker(file_name, meta, usage, options);
    }

    ModuleKind::NONE
}

fn import_syntax_affects_module_resolution(options: &CompilerOptions) -> bool {
    let module_resolution = options.get_module_resolution_kind();
    ModuleResolutionKind::NODE16 <= module_resolution
        && module_resolution <= ModuleResolutionKind::NODE_NEXT
        || options.get_resolve_package_json_exports()
        || options.get_resolve_package_json_imports()
}

pub(crate) fn get_emit_syntax_for_usage_location_worker<'db>(
    file_name: &str,
    meta: &SourceFileMetaData,
    usage: P<'db, Node<'db>>,
    options: &CompilerOptions,
) -> ResolutionMode {
    let parent = usage.parent().unwrap();
    if ast::is_require_call(parent, false /*requireStringLiteralLikeArgument*/)
        || ast::is_external_module_reference(parent)
            && ast::is_import_equals_declaration(parent.parent().unwrap())
    {
        return ModuleKind::COMMON_JS;
    }
    let file_emit_mode = ast::get_emit_module_format_of_file_worker(file_name, options, meta);
    if let Some(call) =
        ast::walk_up_parenthesized_expressions(parent).filter(|&n| ast::is_import_call(n))
    {
        if ast::is_source_phase_import_call(call) {
            return ModuleKind::ES_NEXT;
        }
        if ast::should_transform_import_call(file_name, options, file_emit_mode) {
            return ModuleKind::COMMON_JS;
        }
        return ModuleKind::ES_NEXT;
    }
    // If we're in --module preserve on an input file, we know that an import
    // is an import. But if this is a declaration file, we'd prefer to use the
    // impliedNodeFormat. Since we want things to be consistent between the two,
    // we need to issue errors when the user writes ESM syntax in a definitely-CJS
    // file, until/unless declaration emit can indicate a true ESM import. On the
    // other hand, writing CJS syntax in a definitely-ESM file is fine, since declaration
    // emit preserves the CJS syntax.
    if file_emit_mode == ModuleKind::COMMON_JS {
        return ModuleKind::COMMON_JS;
    } else if file_emit_mode.is_non_node_esm() || file_emit_mode == ModuleKind::PRESERVE {
        return ModuleKind::ES_NEXT;
    }
    ModuleKind::NONE
}

pub(crate) fn str_slice(group: &[String]) -> Vec<&str> {
    group.iter().map(std::string::String::as_str).collect()
}
