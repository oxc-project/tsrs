// The Rust compiler backend: newCompilerTest (compiler_runner.go), makeUnitsFromTest's tsconfig parsing
// (test_case_parser.go), and CompileFiles/SetOptionsFromTestConfig (harnessutil.go). Every compilation runs Go's
// compileFilesWithHost, pre-/post-emit programs and emit included (emit_harness), whichever baselines are compared.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Mutex;

use rustc_hash::FxHashMap;
use tsrs_ast::{
    self as ast, Diagnostic, Kind, Node, NodeFlags, SourceFile, SourceFileLike,
    SourceFileParseOptions,
};
use tsrs_compiler::{self as compiler, CompilerHost};
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{CompilerOptions, P, ScriptKind, Tristate};
use tsrs_tsoptions::{self as tsoptions, ParsedCommandLine};
use tsrs_vfs::{FS, bundled::embed as bundled, vfstest};

use crate::checkorderfuzz::{self, FuzzQueryKind};
use crate::checkorderfuzz_ls;
use crate::compiler_runner::{self, Outcome, TestItem};
use crate::diagnosticwriter::{Diag, FileLike};
use crate::harnessutil::{
    HarnessOptions, OptionTable, TEST_LIB_FOLDER, TestConfiguration, TestFile,
};
use crate::options::{parse_test_ts_config, test_compiler_options, unsupported_reason};
use crate::test_case_parser;
use crate::tsbaseline;

pub struct Batch<'db> {
    pub storage: tsrs_compiler::ProgramStorage<'db>,
    pub cache: Mutex<FxHashMap<(String, String, bool, bool, String), P<'db, SourceFile<'db>>>>,
}
impl<'db> std::ops::Deref for Batch<'db> {
    type Target = tsrs_compiler::ProgramStorage<'db>;
    fn deref(&self) -> &Self::Target {
        &self.storage
    }
}
pub(crate) type TestDb<'db> = &'db Batch<'db>;

// cachedCompilerHost
struct CachedCompilerHost<'db> {
    db: TestDb<'db>,
    inner: Arc<dyn CompilerHost<'db> + 'db>,
}

impl<'db> CompilerHost<'db> for CachedCompilerHost<'db> {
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
        let db = self.db;
        let text = self.fs().read_file(&opts.file_name)?;
        let script_kind = tsrs_core::get_script_kind_from_file_name(&opts.file_name);
        assert!(
            script_kind != ScriptKind::Unknown,
            "Unknown script kind for file  {}",
            opts.file_name
        );

        // Only library files are shared across tests; caching test files would retain every test's ASTs.
        let compare = ComparePathsOptions {
            current_directory: String::new(),
            use_case_sensitive_file_names: self.fs().use_case_sensitive_file_names(),
        };
        if !tspath::contains_path(self.default_library_path(), &opts.file_name, &compare)
            && !tspath::contains_path(TEST_LIB_FOLDER, &opts.file_name, &compare)
        {
            return Some(tsrs_parser::parse_source_file(db, opts, &text, script_kind));
        }

        let key = (
            opts.file_name.clone(),
            opts.path.as_str().to_string(),
            opts.external_module_indicator_options.jsx,
            opts.external_module_indicator_options.force,
            format!("{script_kind:?}{text}"),
        );
        if let Some(cached) = db.cache.lock().unwrap().get(&key).copied() {
            return Some(cached);
        }
        let source_file = tsrs_parser::parse_source_file(db, opts, &text, script_kind);
        db.cache.lock().unwrap().insert(key, source_file);
        Some(source_file)
    }
    fn get_content_mapped_source_files(
        &self,
        parse_options: SourceFileParseOptions,
        mapper: &tsrs_contentmapper::Mapper,
    ) -> Result<tsrs_contentmapper::SourceFiles<'db>, tsrs_contentmapper::Error> {
        self.inner.get_content_mapped_source_files(parse_options, mapper)
    }
    fn content_mapper_project(&self) -> Option<Arc<dyn tsrs_contentmapper::Project>> {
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

fn test_lib_folder_map() -> Vec<(String, String)> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else if let Ok(b) = std::fs::read(&p) {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.push((
                    format!("{TEST_LIB_FOLDER}/{rel}"),
                    tsrs_core::utf8::from_utf8_lossy(&b).into_owned(),
                ));
            }
        }
    }

    let root = compiler_runner::testdata_path().join("tests/lib");
    let mut out = Vec::new();
    walk(&root, &root, &mut out);
    out
}

enum Compiled<'db> {
    Result(Box<CompilationResult<'db>>),
    Unsupported(String),
}

pub(crate) struct CompilationResult<'db> {
    pub(crate) diagnostics: Vec<P<'db, Diagnostic<'db>>>,
    options: P<'db, CompilerOptions>,
    pub(crate) program: Arc<compiler::Program<'db>>,
    harness_options: HarnessOptions,
    pub(crate) host: Arc<dyn CompilerHost<'db> + 'db>,
    pub(crate) tsconfig: Option<P<'db, ParsedCommandLine<'db>>>,
    // The emit outputs (docs/EMIT.md section 8).
    pub(crate) emit: Option<crate::emit_harness::EmitOutputs<'db>>,
}

/// Dev metric for the option sweep (docs/EMIT.md section 13, wave E12): `TSRS_TEST_DTS_ONLY=1` with
/// `--baselines js` compiles every test that emits declarations with `emitDeclarationOnly` forced on and
/// compares only the `.d.ts` outputs with the `.d.ts` sections of the reference `.js` baseline
/// (`compiler_runner::extract_dts_block`). Not a gate: forcing the option can change diagnostics. Write the
/// results elsewhere (`TSRS_TEST_RESULTS=...`).
pub(crate) fn dts_only_mode() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("TSRS_TEST_DTS_ONLY").as_deref() == Ok("1"))
}

fn js_baselines() -> bool {
    crate::extra_baselines() & crate::EXTRA_JS != 0
}

// Go `result.Repeat` / `compileDeclarationFiles` call CompileFilesEx again with the test's harness settings.
struct Recompiler<'a> {
    harness_options: &'a HarnessOptions,
    current_directory: &'a str,
    symlinks: &'a BTreeMap<String, String>,
}

impl<'db> crate::emit_harness::Recompile<'db> for Recompiler<'_> {
    fn compile(
        &self,
        db: crate::compile::TestDb<'db>,
        input_files: &[TestFile],
        other_files: &[TestFile],
        options: CompilerOptions,
        tsconfig: Option<P<'db, ParsedCommandLine<'db>>>,
    ) -> CompilationResult<'db> {
        compile_files_ex(
            db,
            input_files,
            other_files,
            self.harness_options,
            options,
            self.current_directory,
            self.symlinks,
            tsconfig,
        )
    }
}

fn compile_files<'db>(
    db: crate::compile::TestDb<'db>,
    input_files: &[TestFile],
    other_files: &[TestFile],
    test_config: Option<&TestConfiguration>,
    tsconfig: Option<P<'db, ParsedCommandLine<'db>>>,
    current_directory: &str,
    symlinks: &BTreeMap<String, String>,
) -> Result<Compiled<'db>, String> {
    let (mut compiler_options, harness_options) =
        test_compiler_options(db, test_config, tsconfig, current_directory)?;
    if dts_only_mode() && js_baselines() {
        if compiler_options.get_emit_declarations() {
            compiler_options.emit_declaration_only = Tristate::True;
        } else {
            compiler_options.no_emit = Tristate::True;
        }
    }
    if let Some(reason) = unsupported_reason(&compiler_options) {
        return Ok(Compiled::Unsupported(reason));
    }

    let result = compile_files_ex(
        db,
        input_files,
        other_files,
        &harness_options,
        compiler_options,
        current_directory,
        symlinks,
        tsconfig,
    );
    Ok(Compiled::Result(Box::new(result)))
}

fn compile_files_ex<'db>(
    db: crate::compile::TestDb<'db>,
    input_files: &[TestFile],
    other_files: &[TestFile],
    harness_options: &HarnessOptions,
    mut compiler_options: CompilerOptions,
    current_directory: &str,
    symlinks: &BTreeMap<String, String>,
    tsconfig: Option<P<'db, ParsedCommandLine<'db>>>,
) -> CompilationResult<'db> {
    // tsrs-only: the scheduling sweep overrides upstream's program concurrency without changing the fixture.
    if let Some(count) = crate::test_checkers() {
        compiler_options.checkers = Some(count);
        compiler_options.single_threaded = Tristate::False;
    }
    let mut program_file_names = Vec::new();
    program_file_names.extend(input_files.iter().filter_map(|file| {
        let file_name = tspath::get_normalized_absolute_path(&file.unit_name, current_directory);
        if !tspath::file_extension_is(&file_name, tspath::EXTENSION_JSON)
            && !tspath::file_extension_is(&file_name, tspath::EXTENSION_TS_BUILD_INFO)
        {
            Some(file_name)
        } else {
            None
        }
    }));

    // Performance optimization; avoid copying in the /.lib folder if the test doesn't need it.
    let mut include_lib_dir =
        input_files.iter().any(|file| file.content.contains(&format!("{TEST_LIB_FOLDER}/")));

    // Files from testdata\lib that are requested by "@libFiles"
    for lib_file in &harness_options.lib_files {
        if lib_file == "lib.d.ts" && compiler_options.no_lib != Tristate::True {
            // We used to override lib with a custom lib.d.ts for some reason. Skip this unless it becomes necessary.
            continue;
        }
        program_file_names.push(tspath::combine_paths(TEST_LIB_FOLDER, &[lib_file]));
        include_lib_dir = true;
    }

    let abs = |p: &mut String| {
        if !p.is_empty() {
            *p = tspath::get_normalized_absolute_path(p, current_directory);
        }
    };
    abs(&mut compiler_options.out_dir);
    abs(&mut compiler_options.project);
    abs(&mut compiler_options.root_dir);
    abs(&mut compiler_options.ts_build_info_file);
    abs(&mut compiler_options.base_url);
    abs(&mut compiler_options.declaration_dir);
    if let Some(root_dirs) = &mut compiler_options.root_dirs {
        for d in root_dirs.iter_mut() {
            *d = tspath::get_normalized_absolute_path(d, current_directory);
        }
    }
    if let Some(type_roots) = &mut compiler_options.type_roots {
        for d in type_roots.iter_mut() {
            *d = tspath::get_normalized_absolute_path(d, current_directory);
        }
    }

    // Create fake FS for testing
    let mut testfs: BTreeMap<String, vfstest::MapFile> = BTreeMap::new();
    testfs.extend(input_files.iter().chain(other_files).map(|file| {
        (
            tspath::get_normalized_absolute_path(&file.unit_name, current_directory),
            vfstest::MapFile::from(file.content.as_str()),
        )
    }));
    testfs.extend(symlinks.iter().map(|(src, target)| {
        (
            tspath::get_normalized_absolute_path(src, current_directory),
            vfstest::symlink(&tspath::get_normalized_absolute_path(target, current_directory)),
        )
    }));
    if include_lib_dir {
        testfs
            .extend(test_lib_folder_map().into_iter().map(|(k, v)| (k, vfstest::MapFile::from(v))));
    }

    let fs = vfstest::from_map(testfs, harness_options.use_case_sensitive_file_names);
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(fs));
    let recorder = crate::emit_harness::new_output_recorder_fs(Arc::clone(&fs));
    let fs: Arc<dyn FS> = Arc::<crate::emit_harness::OutputRecorderFS>::clone(&recorder);

    let config_file = tsconfig.and_then(|t| t.config_file);
    let errors = tsconfig.map_or_default(|t| t.errors.clone());
    let base_directory = tsconfig
        .map(|t| t.get_current_directory().to_string())
        .filter(|directory| !directory.is_empty())
        .unwrap_or_else(|| current_directory.to_string());
    let mut config = tsoptions::new_parsed_command_line(
        P::new_owned(db, compiler_options),
        program_file_names,
        tsconfig.map_or_default(|config| config.project_references().to_vec()),
        ComparePathsOptions {
            current_directory: base_directory,
            use_case_sensitive_file_names: harness_options.use_case_sensitive_file_names,
        },
    );
    if let Some(tsconfig) = tsconfig {
        config.parsed_config.content_mappers = Arc::clone(&tsconfig.parsed_config.content_mappers);
    }
    config.config_file = config_file;
    config.errors = errors;
    let config = db.store_config(config);

    let mapper_host = (config.compiler_options().unwrap().run_external_code.is_true()
        && !config.content_mappers().is_empty())
    .then(|| {
        tsrs_contentmapper::new_host(
            &tsrs_core::context::Context::background(),
            tsrs_contentmappertest::new_spawner(),
            tsrs_core::Locale::DEFAULT,
        )
    });
    let project = mapper_host.as_ref().and_then(|host| {
        host.project(tsrs_contentmapper::ProjectSpec {
            config_file_name: config.config_name().to_string(),
            mappers: config.shared_content_mappers(),
            compiler_options: config.compiler_options().map(|options| db.mapper_options(options)),
        })
    });
    let inner = compiler::new_compiler_host(
        db,
        current_directory,
        fs,
        &bundled::lib_path(),
        None,
        None,
        project.clone(),
    );
    let host: Arc<dyn CompilerHost<'db> + 'db> = Arc::new(CachedCompilerHost { db, inner });
    let (diagnostics, program, emit_result) = crate::emit_harness::compile_files_with_host_emit(
        db,
        &host,
        config,
        harness_options,
        &|host, config| create_program_like(db, host, config),
    );
    let options = program.options();
    let emit =
        crate::emit_harness::new_emit_outputs(&recorder, &program, &options, &*host, emit_result);
    let result = CompilationResult {
        diagnostics,
        options,
        program,
        harness_options: harness_options.clone(),
        host: Arc::clone(&host),
        tsconfig,
        emit: Some(emit),
    };
    checkorderfuzz::fuzz_check_order(db, &host, config, harness_options);
    if let Some(project) = project {
        project.close().expect("close test mapper project");
    }
    if let Some(mapper_host) = mapper_host {
        mapper_host.close().expect("close test mapper host");
    }
    result
}

// harnessutil.go:1131 testBuildInfoReader: reads the build info as if this compiler had written it.
struct TestBuildInfoReader<'db> {
    inner: Box<dyn tsrs_incremental::BuildInfoReader<'db> + 'db>,
}

impl<'db> tsrs_incremental::BuildInfoReader<'db> for TestBuildInfoReader<'db> {
    fn read_build_info(
        &self,
        config: &ParsedCommandLine<'db>,
    ) -> Option<tsrs_incremental::BuildInfo> {
        let mut r = self.inner.read_build_info(config)?;
        r.version = tsrs_core::version().to_string();
        r.tsrs_version = tsrs_incremental::TSRS_VERSION.to_string();
        Some(r)
    }
}

// harnessutil.go:1148 (createProgram), used by the emit harness.
fn create_program_like<'db>(
    db: crate::compile::TestDb<'db>,
    host: Arc<dyn CompilerHost<'db> + 'db>,
    config: P<'db, ParsedCommandLine<'db>>,
) -> Arc<dyn compiler::ProgramLike<'db> + 'db> {
    create_program_with_checkers(db, host, config, None, false)
}

// harnessutil.go:1153 (createProgramWithCheckers): an `incremental` program is wrapped in `incremental.NewProgram`
// like Go's. tsrs-only: `checker_regions` puts each checker in a region of its own, which freeing the program gives
// back (`ProgramOptions::checker_regions`; the check order fuzzing frees each trial's program).
pub(crate) fn create_program_with_checkers<'db>(
    db: crate::compile::TestDb<'db>,
    host: Arc<dyn CompilerHost<'db> + 'db>,
    config: P<'db, ParsedCommandLine<'db>>,
    assign_checkers: Option<compiler::AssignCheckers<'db>>,
    checker_regions: bool,
) -> Arc<dyn compiler::ProgramLike<'db> + 'db> {
    let program = create_program(db, Arc::clone(&host), config, assign_checkers, checker_regions);
    if config.compiler_options().unwrap().incremental.is_true() {
        let reader = TestBuildInfoReader {
            inner: tsrs_incremental::new_build_info_reader(Arc::clone(&host)),
        };
        let old_program = tsrs_incremental::read_build_info_program(db, config, &reader, &*host);
        let incremental_program = tsrs_incremental::new_program(
            program,
            old_program,
            tsrs_incremental::create_host(host),
            None,
            false,
        );
        return incremental_program;
    }
    program
}

// harnessutil.go:1153 (createProgramWithCheckers) without the incremental wrapper.
fn create_program<'db>(
    db: crate::compile::TestDb<'db>,
    host: Arc<dyn CompilerHost<'db> + 'db>,
    config: P<'db, ParsedCommandLine<'db>>,
    assign_checkers: Option<compiler::AssignCheckers<'db>>,
    checker_regions: bool,
) -> Arc<compiler::Program<'db>> {
    let mut opts = compiler::ProgramOptions::new(config, host);
    if program_is_single_threaded() {
        opts.single_threaded = Tristate::True;
    }
    opts.assign_checkers = assign_checkers;
    opts.checker_regions = checker_regions;
    compiler::new_program(db, &compiler::Context::default(), opts)
        .expect("a program without cancellation is always created")
}

// How the harness makes a program: createProgram (an `incremental` program is wrapped in the emit harness, see
// `create_program_like`).
pub(crate) type CreateProgram<'db> = dyn Fn(
        Arc<dyn CompilerHost<'db> + 'db>,
        P<'db, ParsedCommandLine<'db>>,
    ) -> Arc<dyn compiler::ProgramLike<'db> + 'db>
    + 'db;

// harnessutil.go:740
// getCheckerDiagnostics returns the semantic and global diagnostics of
// program, querying the checker in the given order.
pub(crate) fn get_checker_diagnostics<'db>(
    ctx: &compiler::Context,
    host: &Arc<dyn CompilerHost<'db> + 'db>,
    config: P<'db, ParsedCommandLine<'db>>,
    program: &dyn compiler::ProgramLike<'db>,
    order: &str,
    create_program: &CreateProgram<'db>,
) -> Vec<P<'db, Diagnostic<'db>>> {
    let mut files = Vec::new();
    files.extend(
        program
            .get_source_files()
            .iter()
            .copied()
            .filter(|&file| !program.program().skip_type_checking(file, false)),
    );
    let mut result = Vec::new();
    match order {
        "" | "default" => {
            result.extend(program.get_semantic_diagnostics(ctx, None));
            result.extend(program.get_global_diagnostics(ctx));
        }
        "reverse" => {
            for &file in files.iter().rev() {
                result.extend(program.get_semantic_diagnostics(ctx, Some(file)));
            }
            result.extend(program.get_global_diagnostics(ctx));
        }
        "isolated" => {
            for file in &files {
                let isolated = create_program(Arc::clone(host), config);
                let isolated_file = isolated.get_source_file(file.file_name());
                result.extend(isolated.get_semantic_diagnostics(ctx, isolated_file));
                result.extend(isolated.get_global_diagnostics(ctx));
            }
        }
        "typesfirst" => {
            for &file in files.iter().rev() {
                let mut c = program.program().get_type_checker_for_file(ctx, file);
                query_nodes(&mut c, file);
            }
            result.extend(program.get_semantic_diagnostics(ctx, None));
            result.extend(program.get_global_diagnostics(ctx));
        }
        "editorfirst" => {
            make_editor_requests(ctx, program, &files);
            result.extend(program.get_semantic_diagnostics(ctx, None));
            result.extend(program.get_global_diagnostics(ctx));
        }
        _ => panic!("unknown check order {order}"),
    }
    compiler::sort_and_deduplicate_diagnostics(&result)
}

// harnessutil.go:785
// emitInOrder emits program, querying the checker in the given order: each
// file emitted separately, in reverse or in a program of its own, or after
// querying every node of every file in reverse.
pub(crate) fn emit_in_order<'db>(
    ctx: &compiler::Context,
    host: &Arc<dyn CompilerHost<'db> + 'db>,
    config: P<'db, ParsedCommandLine<'db>>,
    program: &dyn compiler::ProgramLike<'db>,
    order: &str,
    create_program: &CreateProgram<'db>,
) -> compiler::EmitResult<'db> {
    let options = program.options();
    // Go `Emit` returns nil only on cancellation.
    if order.is_empty()
        || order == "default"
        || !options.out_file.is_empty()
        || options.no_emit_on_error.is_true()
    {
        // Emitting files separately would change what a bundle or an emit
        // blocked by errors contains.
        return program.emit(ctx, compiler::EmitOptions::default()).unwrap_or_default();
    }
    let files = program.get_source_files();
    if order == "typesfirst" {
        for &file in files.iter().rev() {
            if program.program().skip_type_checking(file, false) {
                continue;
            }
            let mut c = program.program().get_type_checker_for_file(ctx, file);
            query_nodes(&mut c, file);
        }
        return program.emit(ctx, compiler::EmitOptions::default()).unwrap_or_default();
    }
    if order == "editorfirst" {
        let mut checked = Vec::new();
        checked.extend(
            files
                .iter()
                .copied()
                .filter(|&file| !program.program().skip_type_checking(file, false)),
        );
        make_editor_requests(ctx, program, &checked);
        return program.emit(ctx, compiler::EmitOptions::default()).unwrap_or_default();
    }
    let mut result = compiler::EmitResult::default();
    let mut emit_file = |p: &dyn compiler::ProgramLike<'db>, file: P<'db, SourceFile<'db>>| {
        let r = p
            .emit(
                ctx,
                compiler::EmitOptions {
                    target_source_files: Some(vec![file]),
                    ..Default::default()
                },
            )
            .unwrap_or_default();
        result.emit_skipped = result.emit_skipped || r.emit_skipped;
        result.diagnostics.extend(r.diagnostics);
        result.emitted_files.extend(r.emitted_files);
        result.source_maps.extend(r.source_maps);
    };
    match order {
        "reverse" => {
            for &file in files.iter().rev() {
                emit_file(program, file);
            }
        }
        "isolated" => {
            for file in files {
                let isolated = create_program(Arc::clone(host), config);
                let isolated_file = isolated
                    .get_source_file(file.file_name())
                    .expect("a program over the same files has the file");
                emit_file(isolated.as_ref(), isolated_file);
            }
        }
        _ => panic!("unknown check order {order}"),
    }
    result.diagnostics = compiler::sort_and_deduplicate_diagnostics(&result.diagnostics);
    result
}

// harnessutil.go:835
fn query_nodes<'db>(c: &mut tsrs_checker::Checker<'db, 'db>, file: P<'db, SourceFile<'db>>) {
    fn visit<'db>(n: P<'db, Node<'db>>, nodes: &mut Vec<P<'db, Node<'db>>>) -> bool {
        if !n.flags().intersects(NodeFlags::Reparsed) {
            nodes.push(n);
        }
        n.for_each_child(&mut |child| visit(child, nodes));
        false
    }

    let mut nodes = Vec::new();
    file.as_node().for_each_child(&mut |n| visit(n, &mut nodes));
    for &n in nodes.iter().rev() {
        if ast::is_expression_node(n) || n.kind() == Kind::Identifier || ast::is_declaration_name(n)
        {
            for kind in checkorderfuzz::fuzz_basic_query_kinds(n) {
                checkorderfuzz::fuzz_query_result(c, n, kind);
            }
        }
    }
}

// harnessutil.go:858
// makeEditorRequests asks for signature help at every argument of each of
// files, its inlay hints, then hover over every name, innermost and last
// first.
fn make_editor_requests<'db>(
    ctx: &compiler::Context,
    program: &dyn compiler::ProgramLike<'db>,
    files: &[P<'db, SourceFile<'db>>],
) {
    let lang = checkorderfuzz_ls::fuzz_language_service(program.program());
    for &file in files.iter().rev() {
        let mut nodes = checkorderfuzz::fuzz_nodes(file);
        nodes.retain(|n| !ast::position_is_synthesized(n.pos()));
        for &n in nodes.iter().rev() {
            if let Some(parent) = n.parent()
                && ast::is_call_or_new_expression(parent)
                && Some(n) != parent.expression()
            {
                checkorderfuzz_ls::fuzz_ls_result(
                    ctx,
                    &lang,
                    file,
                    Some(n),
                    FuzzQueryKind::SignatureHelp,
                );
            }
        }
        checkorderfuzz_ls::fuzz_ls_result(ctx, &lang, file, None, FuzzQueryKind::InlayHints);
        for &n in nodes.iter().rev() {
            if ast::is_identifier(n) {
                checkorderfuzz_ls::fuzz_ls_result(ctx, &lang, file, Some(n), FuzzQueryKind::Hover);
            }
        }
    }
}

// compiler_runner.go runSingleConfigTest: the skips, then the test with the errors it reports (Go `t.Error`).
pub(crate) fn run(db: crate::compile::TestDb<'_>, item: &TestItem, table: &OptionTable) -> Outcome {
    let basename = tspath::get_base_file_name(&item.path);
    if programs_have_several_checkers()
        && let Some(msg) = compiler_runner::concurrent_skipped_test(&basename)
    {
        return Outcome::Skip(format!("Skipping in concurrent mode: {msg}"));
    }
    // compiler_runner.go runTest: the subtest's name.
    let test_name =
        if item.config.is_empty() { basename } else { format!("{basename} {}", item.config) };
    checkorderfuzz::begin_test(test_name);
    let outcome = run_single_config_test(db, item, table);
    let errors = checkorderfuzz::end_test();
    if errors.is_empty() { outcome } else { Outcome::Error(errors.join("\n")) }
}

// newCompilerTest + verifyDiagnostics
fn run_single_config_test(
    db: crate::compile::TestDb<'_>,
    item: &TestItem,
    table: &OptionTable,
) -> Outcome {
    let content = compiler_runner::read_test_file(&item.path);
    let named_configuration =
        match compiler_runner::find_configuration(&content, table, &item.config) {
            Ok(c) => c,
            Err(e) => return Outcome::Error(e),
        };
    let payload = test_case_parser::make_units_from_test(&content, &item.path);
    let mut harness_config: TestConfiguration =
        named_configuration.map_or_default(|config| config.config);
    let ts_config = parse_test_ts_config(db, &payload, &harness_config);

    let split = compiler_runner::split_units(
        &payload,
        &mut harness_config,
        ts_config.as_deref().map(|t| t.parsed_config.file_names.as_slice()),
    );
    let compiler_runner::SplitUnits {
        current_directory,
        ts_config_files,
        mut to_be_compiled,
        mut other_files,
    } = split;

    let result = match compile_files(
        db,
        &to_be_compiled,
        &other_files,
        Some(&harness_config),
        ts_config,
        &current_directory,
        &payload.symlinks,
    ) {
        Ok(Compiled::Result(r)) => *r,
        // Go checks SkipUnsupportedCompilerOptions after compiling; checking first keeps crashes in
        // unsupported configurations (which have no reference baselines) out of the results.
        Ok(Compiled::Unsupported(reason)) => match reason.strip_prefix("fatal: ") {
            Some(fatal) => return Outcome::Error(fatal.to_string()),
            None => return Outcome::Skip(reason),
        },
        Err(e) => return Outcome::Error(e),
    };

    let mapped = result
        .program
        .get_source_files()
        .iter()
        .copied()
        .filter_map(|file| result.program.get_content_mapper(file).map(|mapper| (file, mapper)))
        .collect::<Vec<_>>();
    let is_mapped = |name: &str| mapped.iter().any(|(file, _)| file.file_name() == name);
    if !mapped.is_empty() {
        for input in to_be_compiled.iter_mut().chain(&mut other_files) {
            if let Some(file) = result.program.get_source_file(&input.unit_name)
                && !file.content_mapper().is_empty()
            {
                input.content = file.text().to_string();
            }
        }
        let actual = tsbaseline::content_mapper_baseline(&mapped, &result.diagnostics);
        let expected = compiler_runner::read_reference_extra_baseline(
            &item.suite,
            &item.name,
            "contentmapper",
        );
        if !crate::baseline::baseline_matches(expected.as_deref(), &actual) {
            return Outcome::Error(format!(
                ".contentmapper: {}",
                crate::baseline::first_byte_difference(expected.as_deref(), &actual)
            ));
        }
    }
    let mut diagnostics = result.diagnostics.clone();
    diagnostics
        .retain(|diagnostic| diagnostic.file().is_none_or(|file| !is_mapped(file.file_name())));
    let diags = convert_diagnostics(&diagnostics);
    let files: Vec<TestFile> = ts_config_files
        .iter()
        .chain(&to_be_compiled)
        .chain(&other_files)
        .filter(|file| !is_mapped(&file.unit_name))
        .cloned()
        .collect();
    let errors = tsbaseline::do_error_baseline(&files, &diags, result.options.pretty.is_true());
    let js = verify_javascript_output(
        db,
        item,
        &result,
        &ts_config_files,
        &to_be_compiled,
        &other_files,
        &payload,
        &current_directory,
    );
    let maps = verify_source_maps(&result);
    let types_and_symbols = verify_types_and_symbols(item, &result, &to_be_compiled, &other_files);
    Outcome::Baseline(errors, types_and_symbols, js, maps)
}

// compiler_runner.go:429
const SKIPPED_EMIT_TESTS: [&str; 8] = [
    "filesEmittingIntoSameOutput.ts",
    "jsFileCompilationWithJsEmitPathSameAsInput.ts",
    "grammarErrors.ts",
    "jsFileCompilationEmitBlockedCorrectly.ts",
    "jsDeclarationsReexportAliasesEsModuleInterop.ts",
    "jsFileCompilationWithoutJsExtensions.ts",
    "typeOnlyMerge2.ts",
    "typeOnlyMerge3.ts",
];

// compiler_runner.go:440 (verifyJavaScriptOutput). `None`: no `.js` baseline for this test (not requested, no
// non-declaration files, or a skipped emit test); a panic while building it is `Err` (Go RecoverAndFail).
fn verify_javascript_output<'db>(
    db: crate::compile::TestDb<'db>,
    item: &TestItem,
    result: &CompilationResult<'db>,
    ts_config_files: &[TestFile],
    to_be_compiled: &[TestFile],
    other_files: &[TestFile],
    payload: &test_case_parser::TestCaseContent,
    current_directory: &str,
) -> Option<Result<String, String>> {
    if !js_baselines() || result.emit.is_none() {
        return None;
    }
    // compiler_runner.go:286
    let has_non_dts_files = payload
        .test_unit_data
        .iter()
        .any(|unit| !tspath::file_extension_is(&unit.name, tspath::EXTENSION_DTS));
    if !has_non_dts_files {
        return None;
    }
    if SKIPPED_EMIT_TESTS.contains(&tspath::get_base_file_name(&item.path).as_ref()) {
        return None;
    }
    if dts_only_mode() {
        if !result.options.get_emit_declarations() {
            return None;
        }
        let outputs = result.emit.as_ref().unwrap();
        let mut text = String::new();
        text.extend(
            outputs
                .dts
                .values()
                .map(|file| crate::emit_harness::file_output(file, &result.harness_options)),
        );
        return Some(Ok(if text.is_empty() {
            crate::baseline::NO_CONTENT.to_string()
        } else {
            text
        }));
    }
    let header_components = tspath::get_path_components_relative_to(
        &compiler_runner::testdata_path().to_string_lossy(),
        &item.path,
        &ComparePathsOptions::default(),
    );
    let header = tspath::get_path_from_path_components(&header_components);
    let recompiler = Recompiler {
        harness_options: &result.harness_options,
        current_directory,
        symlinks: &payload.symlinks,
    };
    let run = std::panic::AssertUnwindSafe(|| {
        crate::emit_harness::do_js_emit_baseline(
            db,
            &header,
            &result.options,
            result,
            ts_config_files,
            to_be_compiled,
            other_files,
            &result.harness_options,
            &recompiler,
        )
    });
    match std::panic::catch_unwind(run) {
        Ok(r) => Some(r),
        Err(_) => Some(Err(crate::worker::take_last_panic_message())),
    }
}

// verifyTypesAndSymbols (compiler_runner.go), on the post-emit program as in Go.
fn verify_types_and_symbols(
    item: &TestItem,
    result: &CompilationResult<'_>,
    to_be_compiled: &[TestFile],
    other_files: &[TestFile],
) -> Option<compiler_runner::TypesAndSymbols> {
    if crate::extra_baselines() == 0 || result.harness_options.no_types_and_symbols {
        return None;
    }
    let program = &*result.program;
    let all_files: Vec<TestFile> = to_be_compiled
        .iter()
        .chain(other_files)
        .filter(|f| program.get_source_file(&f.unit_name).is_some())
        .cloned()
        .collect();
    let header_components = tspath::get_path_components_relative_to(
        &compiler_runner::testdata_path().to_string_lossy(),
        &item.path,
        &ComparePathsOptions::default(),
    );
    let header = tspath::get_path_from_path_components(&header_components);
    let (types, symbols) = crate::type_symbol_baseline::do_type_and_symbol_baseline(
        &header,
        program,
        &all_files,
        !result.diagnostics.is_empty(),
    );
    Some(compiler_runner::TypesAndSymbols { types, symbols })
}

// compiler_runner.go:468 (verifySourceMapOutput) and :485 (verifySourceMapRecord). A panic or `t.Fatal` is `Err`.
fn verify_source_maps(
    result: &CompilationResult<'_>,
) -> Option<compiler_runner::SourceMapBaselines> {
    let want = crate::extra_baselines();
    if want & (crate::EXTRA_JSMAP | crate::EXTRA_SOURCEMAP) == 0 {
        return None;
    }
    let outputs = result.emit.as_ref()?;
    let program = &*result.program;
    let get_program_source_text =
        |name: &str| program.get_source_file(name).map(|f| f.original_text().to_string());
    let get_source_map_record = || {
        let source_maps: Vec<crate::sourcemap_recorder::SourceMapRecordInput> = outputs
            .emit_result
            .source_maps
            .iter()
            .map(|m| crate::sourcemap_recorder::SourceMapRecordInput {
                generated_file: &m.generated_file,
                input_source_file_names: &m.input_source_file_names,
                source_map: &m.source_map,
            })
            .collect();
        crate::sourcemap_recorder::get_source_map_record(
            &source_maps,
            |name| outputs.js.get(name).cloned(),
            |name| outputs.dts.get(name).cloned(),
            |name| program.get_source_file(name).map(|f| (f.addr(), f.original_text().to_string())),
        )
    };
    let maps: Vec<TestFile> = outputs.maps.values().cloned().collect();
    let sm = crate::sourcemap_baseline::SourceMapCompilationResult {
        maps: &maps,
        dts_count: outputs.dts.len(),
        number_of_js_files: outputs
            .js
            .values()
            .filter(|f| !tspath::file_extension_is(&f.unit_name, tspath::EXTENSION_JSON))
            .count(),
        diagnostics_count: result.diagnostics.len(),
        outputs: &outputs.outputs,
        inputs: &outputs.inputs,
        get_program_source_text: &get_program_source_text,
        get_source_map_record: &get_source_map_record,
    };
    let catch = |f: &dyn Fn() -> Result<Option<String>, String>| match std::panic::catch_unwind(
        std::panic::AssertUnwindSafe(f),
    ) {
        Ok(Ok(Some(s))) => Some(Ok(s)),
        Ok(Ok(None)) => None,
        Ok(Err(fatal)) => Some(Err(fatal)),
        Err(_) => Some(Err(crate::worker::take_last_panic_message())),
    };
    let js_map = if want & crate::EXTRA_JSMAP != 0 {
        catch(&|| {
            crate::sourcemap_baseline::do_sourcemap_baseline(
                "",
                &result.options,
                &sm,
                &result.harness_options,
            )
            .map(|r| r.map(|(_, s)| s))
        })
    } else {
        None
    };
    let sourcemap = if want & crate::EXTRA_SOURCEMAP != 0 {
        catch(&|| {
            Ok(Some(
                crate::sourcemap_baseline::do_sourcemap_record_baseline("", &result.options, &sm).1,
            ))
        })
    } else {
        None
    };
    Some(compiler_runner::SourceMapBaselines { js_map, sourcemap })
}

pub(crate) fn convert_diagnostics<'db>(diagnostics: &[P<'db, Diagnostic<'db>>]) -> Vec<Diag> {
    let mut files: FxHashMap<P<'db, SourceFile<'db>>, Rc<FileLike>> = FxHashMap::default();
    diagnostics.iter().map(|d| convert(*d, &mut files)).collect()
}

fn convert<'db>(
    d: P<'db, Diagnostic<'db>>,
    files: &mut FxHashMap<P<'db, SourceFile<'db>>, Rc<FileLike>>,
) -> Diag {
    let file = d.file().map(|f| {
        if !f.content_mapper().is_empty()
            && let Some(mapped) = compiler::diagnosticwriter::diagnostic_file(d)
        {
            return FileLike::new(mapped.file_name().to_string(), mapped.text().to_string());
        }
        Rc::clone(
            files
                .entry(f)
                .or_insert_with(|| FileLike::new(f.file_name().to_string(), f.text().to_string())),
        )
    });
    let identity = if !d.message_text().is_empty() {
        d.message_text().to_string()
    } else if let (Some(m), -1) = (d.message(), d.code()) {
        m.text().to_string()
    } else {
        d.message_key().as_str().to_string()
    };
    let loc = compiler::diagnosticwriter::diagnostic_loc(d);
    Diag {
        file,
        pos: loc.source_pos(),
        end: loc.source_end(),
        code: d.code(),
        category: d.category(),
        source: d.source().to_string(),
        message: d.localize(),
        identity,
        args: d.message_args().to_vec(),
        chain: compiler::diagnosticwriter::diagnostic_message_chain(d)
            .into_iter()
            .map(|child| convert(child, files))
            .collect(),
        related: d.related_information().iter().map(|r| convert(*r, files)).collect(),
    }
}

// Whether the harness's programs are single-threaded (Go testutil.TestProgramIsSingleThreaded); tsrs-only: the
// scheduling sweep's `--checkers` override makes them parallel.
fn program_is_single_threaded() -> bool {
    crate::test_checkers().is_none() && test_program_is_single_threaded()
}

// Whether the harness's programs check on several checkers, which the concurrent skips (compiler_runner.go
// runSingleConfigTest) are about: Go's parallel programs have four; tsrs-only, `--checkers` sets the count.
fn programs_have_several_checkers() -> bool {
    match crate::test_checkers() {
        Some(count) => count > 1,
        None => !test_program_is_single_threaded(),
    }
}

// Go testutil.TestProgramIsSingleThreaded: programs stay single-threaded unless
// TS_TEST_PROGRAM_SINGLE_THREADED says otherwise (Go also goes multi-threaded under the race detector).
pub(crate) fn test_program_is_single_threaded() -> bool {
    static SINGLE_THREADED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SINGLE_THREADED.get_or_init(|| match std::env::var("TS_TEST_PROGRAM_SINGLE_THREADED") {
        Ok(v) => parse_go_bool(&v).unwrap_or(true),
        Err(_) => true,
    })
}

// Go strconv.ParseBool.
fn parse_go_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}
