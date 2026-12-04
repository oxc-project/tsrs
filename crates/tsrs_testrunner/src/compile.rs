// The Rust compiler backend: newCompilerTest (compiler_runner.go), makeUnitsFromTest's tsconfig parsing
// (test_case_parser.go), and CompileFiles/SetOptionsFromTestConfig/compileFilesWithHost (harnessutil.go). The default
// mode type-checks a single program (and collects declaration diagnostics when declarations are emitted); with an emit
// baseline, emit_harness runs Go's pre-/post-emit programs.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use rustc_hash::FxHashMap;
use tsrs_ast::{
    self as ast, Diagnostic, Kind, Node, NodeFlags, SourceFile, SourceFileParseOptions,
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

thread_local! {
    // harnessutil sourceFileCache: parsed library files are shared across the tests a worker runs.
    static SOURCE_FILE_CACHE: RefCell<FxHashMap<(String, String, bool, bool, String), P<SourceFile>>> = RefCell::new(FxHashMap::default());
    // Whether the programs of the test this thread runs may steal work (`work_stealing`), set by `run`.
    static WORK_STEALING: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

// cachedCompilerHost
struct CachedCompilerHost {
    inner: Arc<dyn CompilerHost>,
}

impl CompilerHost for CachedCompilerHost {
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
            return Some(tsrs_parser::parse_source_file(opts, &text, script_kind));
        }

        let key = (
            opts.file_name.clone(),
            opts.path.as_str().to_string(),
            opts.external_module_indicator_options.jsx,
            opts.external_module_indicator_options.force,
            format!("{script_kind:?}{text}"),
        );
        if let Some(cached) = SOURCE_FILE_CACHE.with(|c| c.borrow().get(&key).copied()) {
            return Some(cached);
        }
        let source_file = tsrs_parser::parse_source_file(opts, &text, script_kind);
        SOURCE_FILE_CACHE.with(|c| c.borrow_mut().insert(key, source_file));
        Some(source_file)
    }
    fn get_content_mapped_source_files(
        &self,
        parse_options: SourceFileParseOptions,
        mapper: &tsrs_contentmapper::Mapper,
    ) -> Result<tsrs_contentmapper::SourceFiles, tsrs_contentmapper::Error> {
        self.inner.get_content_mapped_source_files(parse_options, mapper)
    }
    fn content_mapper_project(&self) -> Option<Arc<dyn tsrs_contentmapper::Project>> {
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

enum Compiled {
    Result(Box<CompilationResult>),
    Unsupported(String),
}

pub(crate) struct CompilationResult {
    pub(crate) diagnostics: Vec<P<Diagnostic>>,
    options: &'static CompilerOptions,
    pub(crate) program: &'static compiler::Program,
    harness_options: HarnessOptions,
    pub(crate) host: Arc<dyn CompilerHost>,
    pub(crate) tsconfig: Option<P<ParsedCommandLine>>,
    // The emit outputs, only under `--baselines js` (docs/EMIT.md section 8).
    pub(crate) emit: Option<crate::emit_harness::EmitOutputs>,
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

// Any emit baseline (`.js`, `.js.map`, `.sourcemap.txt`) switches the compilation to Go's pre-/post-emit programs.
fn emit_baselines() -> bool {
    crate::extra_baselines() & (crate::EXTRA_JS | crate::EXTRA_JSMAP | crate::EXTRA_SOURCEMAP) != 0
}

// Go `result.Repeat` / `compileDeclarationFiles` call CompileFilesEx again with the test's harness settings.
struct Recompiler<'a> {
    harness_options: &'a HarnessOptions,
    current_directory: &'a str,
    symlinks: &'a BTreeMap<String, String>,
}

impl crate::emit_harness::Recompile for Recompiler<'_> {
    fn compile(
        &self,
        input_files: &[TestFile],
        other_files: &[TestFile],
        options: CompilerOptions,
        tsconfig: Option<P<ParsedCommandLine>>,
    ) -> CompilationResult {
        compile_files_ex(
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

fn compile_files(
    input_files: &[TestFile],
    other_files: &[TestFile],
    test_config: Option<&TestConfiguration>,
    tsconfig: Option<P<ParsedCommandLine>>,
    current_directory: &str,
    symlinks: &BTreeMap<String, String>,
) -> Result<Compiled, String> {
    let (mut compiler_options, harness_options) =
        test_compiler_options(test_config, tsconfig, current_directory)?;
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

fn compile_files_ex(
    input_files: &[TestFile],
    other_files: &[TestFile],
    harness_options: &HarnessOptions,
    mut compiler_options: CompilerOptions,
    current_directory: &str,
    symlinks: &BTreeMap<String, String>,
    tsconfig: Option<P<ParsedCommandLine>>,
) -> CompilationResult {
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
    let recorder =
        emit_baselines().then(|| crate::emit_harness::new_output_recorder_fs(Arc::clone(&fs)));
    let fs: Arc<dyn FS> = match &recorder {
        Some(r) => Arc::<crate::emit_harness::OutputRecorderFS>::clone(r),
        None => fs,
    };

    let config_file = tsconfig.and_then(|t| t.config_file);
    let errors = tsconfig.map_or_default(|t| t.errors.clone());
    let base_directory = tsconfig
        .map(|t| t.get_current_directory().to_string())
        .filter(|directory| !directory.is_empty())
        .unwrap_or_else(|| current_directory.to_string());
    let mut config = tsoptions::new_parsed_command_line(
        P::new(compiler_options),
        program_file_names,
        Vec::new(),
        ComparePathsOptions {
            current_directory: base_directory,
            use_case_sensitive_file_names: harness_options.use_case_sensitive_file_names,
        },
    );
    config.config_file = config_file;
    config.errors = errors;
    let config = P::new(config);

    let inner =
        compiler::new_compiler_host(current_directory, fs, &bundled::lib_path(), None, None, None);
    let host: Arc<dyn CompilerHost> = Arc::new(CachedCompilerHost { inner });
    if let Some(recorder) = recorder {
        let stealing = work_stealing();
        let (diagnostics, program, emit_result) = crate::emit_harness::compile_files_with_host_emit(
            &host,
            config,
            harness_options,
            &move |host, config| create_program_like(host, config, stealing),
        );
        let options = program.options().get();
        let emit =
            crate::emit_harness::new_emit_outputs(&recorder, program, options, &*host, emit_result);
        let result = CompilationResult {
            diagnostics,
            options,
            program,
            harness_options: harness_options.clone(),
            host: Arc::clone(&host),
            tsconfig,
            emit: Some(emit),
        };
        checkorderfuzz::fuzz_check_order(&host, config, harness_options);
        return result;
    }
    let result = compile_files_with_host(Arc::clone(&host), config, harness_options, tsconfig);
    checkorderfuzz::fuzz_check_order(&host, config, harness_options);
    result
}

// harnessutil.go:1131 testBuildInfoReader: reads the build info as if this compiler had written it.
struct TestBuildInfoReader {
    inner: Box<dyn tsrs_incremental::BuildInfoReader>,
}

impl tsrs_incremental::BuildInfoReader for TestBuildInfoReader {
    fn read_build_info(&self, config: &ParsedCommandLine) -> Option<tsrs_incremental::BuildInfo> {
        let mut r = self.inner.read_build_info(config)?;
        r.version = tsrs_core::version().to_string();
        r.tsrs_version = tsrs_incremental::TSRS_VERSION.to_string();
        Some(r)
    }
}

// harnessutil.go:1148 (createProgram), used by the emit harness (`--baselines js`). The default mode (no emit
// baselines) keeps the plain program below.
fn create_program_like(
    host: Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    work_stealing: bool,
) -> &'static dyn compiler::ProgramLike {
    create_program_with_checkers(host, config, None, work_stealing, false)
}

// harnessutil.go:1153 (createProgramWithCheckers): an `incremental` program is wrapped in `incremental.NewProgram`
// like Go's. tsrs-only: `checker_regions` puts each checker in a region of its own, which freeing the program gives
// back (`ProgramOptions::checker_regions`; the check order fuzzing frees each trial's program).
pub(crate) fn create_program_with_checkers(
    host: Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    assign_checkers: Option<compiler::AssignCheckers>,
    work_stealing: bool,
    checker_regions: bool,
) -> &'static dyn compiler::ProgramLike {
    let program =
        create_program(Arc::clone(&host), config, assign_checkers, work_stealing, checker_regions);
    if config.compiler_options().unwrap().incremental.is_true() {
        let reader = TestBuildInfoReader {
            inner: tsrs_incremental::new_build_info_reader(Arc::clone(&host)),
        };
        let old_program = tsrs_incremental::read_build_info_program(config, &reader, &*host);
        let incremental_program = tsrs_incremental::new_program(
            program,
            old_program,
            tsrs_incremental::create_host(host),
            None,
            false,
        );
        return Box::leak(Box::new(incremental_program.get()));
    }
    Box::leak(Box::new(program))
}

// harnessutil.go:1153 (createProgramWithCheckers) without the incremental wrapper: the default (type-check only)
// mode.
fn create_program(
    host: Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    assign_checkers: Option<compiler::AssignCheckers>,
    work_stealing: bool,
    checker_regions: bool,
) -> &'static compiler::Program {
    let mut opts = compiler::ProgramOptions::new(config, host);
    if program_is_single_threaded() {
        opts.single_threaded = Tristate::True;
    }
    opts.assign_checkers = assign_checkers;
    opts.work_stealing = work_stealing;
    opts.checker_regions = checker_regions;
    compiler::new_program(&compiler::Context::default(), opts)
        .expect("a program without cancellation is always created")
}

fn compile_files_with_host(
    host: Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    harness_options: &HarnessOptions,
    tsconfig: Option<P<ParsedCommandLine>>,
) -> CompilationResult {
    let stealing = work_stealing();
    let program = create_program(Arc::clone(&host), config, None, stealing, false);
    let harness_options = harness_options.clone();
    let ctx = &compiler::Context::default();
    let mut errors = Vec::new();
    errors.extend(program.get_config_file_parsing_diagnostics());
    errors.extend(program.get_program_diagnostics());
    errors.extend(program.get_syntactic_diagnostics(ctx, None));
    errors.extend(get_checker_diagnostics(
        ctx,
        &host,
        config,
        &program,
        &harness_options.check_order,
        &move |host, config| {
            Box::leak(Box::new(create_program(host, config, None, stealing, false)))
        },
    ));
    if harness_options.capture_suggestions {
        errors.extend(program.get_suggestion_diagnostics(ctx, None));
    }
    if program.options().get_emit_declarations() {
        errors.extend(program.get_declaration_diagnostics(ctx, None));
    }
    let errors = compiler::sort_and_deduplicate_diagnostics(&errors);
    CompilationResult {
        diagnostics: errors,
        options: program.options().get(),
        program,
        harness_options,
        host,
        tsconfig,
        emit: None,
    }
}

// How the harness makes a program: createProgram (an `incremental` program is wrapped in the emit harness, see
// `create_program_like`).
pub(crate) type CreateProgram =
    dyn Fn(Arc<dyn CompilerHost>, P<ParsedCommandLine>) -> &'static dyn compiler::ProgramLike;

// harnessutil.go:740
// getCheckerDiagnostics returns the semantic and global diagnostics of
// program, querying the checker in the given order.
pub(crate) fn get_checker_diagnostics(
    ctx: &compiler::Context,
    host: &Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    program: &dyn compiler::ProgramLike,
    order: &str,
    create_program: &CreateProgram,
) -> Vec<P<Diagnostic>> {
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
pub(crate) fn emit_in_order(
    ctx: &compiler::Context,
    host: &Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    program: &dyn compiler::ProgramLike,
    order: &str,
    create_program: &CreateProgram,
) -> compiler::EmitResult {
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
    let mut emit_file = |p: &dyn compiler::ProgramLike, file: P<SourceFile>| {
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
                emit_file(isolated, isolated_file);
            }
        }
        _ => panic!("unknown check order {order}"),
    }
    result.diagnostics = compiler::sort_and_deduplicate_diagnostics(&result.diagnostics);
    result
}

// harnessutil.go:835
fn query_nodes(c: &mut tsrs_checker::Checker, file: P<SourceFile>) {
    fn visit(n: P<Node>, nodes: &mut Vec<P<Node>>) -> bool {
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
fn make_editor_requests(
    ctx: &compiler::Context,
    program: &dyn compiler::ProgramLike,
    files: &[P<SourceFile>],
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
pub(crate) fn run(item: &TestItem, table: &OptionTable) -> Outcome {
    let basename = tspath::get_base_file_name(&item.path);
    if programs_have_several_checkers()
        && let Some(msg) = compiler_runner::concurrent_skipped_test(&basename)
    {
        return Outcome::Skip(format!("Skipping in concurrent mode: {msg}"));
    }
    WORK_STEALING
        .set(no_work_stealing_reason(&basename).is_none() || crate::test_checkers().is_some());
    // compiler_runner.go runTest: the subtest's name.
    let test_name =
        if item.config.is_empty() { basename } else { format!("{basename} {}", item.config) };
    checkorderfuzz::begin_test(test_name);
    let outcome = run_single_config_test(item, table);
    let errors = checkorderfuzz::end_test();
    if errors.is_empty() { outcome } else { Outcome::Error(errors.join("\n")) }
}

// newCompilerTest + verifyDiagnostics
fn run_single_config_test(item: &TestItem, table: &OptionTable) -> Outcome {
    let content = compiler_runner::read_test_file(&item.path);
    let named_configuration =
        match compiler_runner::find_configuration(&content, table, &item.config) {
            Ok(c) => c,
            Err(e) => return Outcome::Error(e),
        };
    let payload = test_case_parser::make_units_from_test(&content, &item.path);
    if payload.global_options.get("runexternalcode").is_some_and(|v| v == "true") {
        return Outcome::Skip("content mappers (runExternalCode) are not supported".to_string());
    }
    let ts_config = parse_test_ts_config(&payload);

    let mut harness_config: TestConfiguration = named_configuration.map_or_default(|c| c.config);
    let split = compiler_runner::split_units(
        &payload,
        &mut harness_config,
        ts_config.map(|t| t.get().parsed_config.file_names.as_slice()),
    );
    let compiler_runner::SplitUnits {
        current_directory,
        ts_config_files,
        to_be_compiled,
        other_files,
    } = split;

    let result = match compile_files(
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

    let diags = convert_diagnostics(&result.diagnostics);
    let files: Vec<TestFile> =
        ts_config_files.iter().chain(&to_be_compiled).chain(&other_files).cloned().collect();
    let errors = tsbaseline::do_error_baseline(&files, &diags, result.options.pretty.is_true());
    let js = verify_javascript_output(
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
fn verify_javascript_output(
    item: &TestItem,
    result: &CompilationResult,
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
            &header,
            result.options,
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

// verifyTypesAndSymbols (compiler_runner.go). Go runs the JS emit (verifyJavaScriptOutput) between the error
// baseline and this; it runs here only under `--baselines js`, so in the default mode checker work the emitter
// would do first does not happen.
fn verify_types_and_symbols(
    item: &TestItem,
    result: &CompilationResult,
    to_be_compiled: &[TestFile],
    other_files: &[TestFile],
) -> Option<compiler_runner::TypesAndSymbols> {
    if crate::extra_baselines() == 0 || result.harness_options.no_types_and_symbols {
        return None;
    }
    let program = result.program;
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
fn verify_source_maps(result: &CompilationResult) -> Option<compiler_runner::SourceMapBaselines> {
    let want = crate::extra_baselines();
    if !emit_baselines() || want & (crate::EXTRA_JSMAP | crate::EXTRA_SOURCEMAP) == 0 {
        return None;
    }
    let outputs = result.emit.as_ref()?;
    let program = result.program;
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
                result.options,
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
                crate::sourcemap_baseline::do_sourcemap_record_baseline("", result.options, &sm).1,
            ))
        })
    } else {
        None
    };
    Some(compiler_runner::SourceMapBaselines { js_map, sourcemap })
}

pub(crate) fn convert_diagnostics(diagnostics: &[P<Diagnostic>]) -> Vec<Diag> {
    let mut files: FxHashMap<P<SourceFile>, Rc<FileLike>> = FxHashMap::default();
    diagnostics.iter().map(|d| convert(*d, &mut files)).collect()
}

fn convert(d: P<Diagnostic>, files: &mut FxHashMap<P<SourceFile>, Rc<FileLike>>) -> Diag {
    let file = d.file().map(|f| {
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
    Diag {
        file,
        pos: d.pos(),
        end: d.end(),
        code: d.code(),
        category: d.category(),
        source: d.source().to_string(),
        message: d.localize(),
        identity,
        args: d.message_args().to_vec(),
        chain: d.message_chain().iter().map(|c| convert(*c, files)).collect(),
        related: d.related_information().iter().map(|r| convert(*r, files)).collect(),
    }
}

// tsrs-only: fast mode's work stealing (`ProgramOptions::work_stealing`; Go has none) stays on in the programs of every
// test, as on the command line, except in these, whose results depend on which files share a checker. Fast mode's
// locality placement puts their a.ts and b.ts on different checkers: each then reports checkOrderAwaitedCycle's
// circularity (TS1062) where Go's one checker reports it once, and clonedTypeParameterUnionOrder's union is made in
// another order (notes/open-history-dependence.md). With the `default` check order nothing has asked a checker about
// either file before the type-check pass, so stealing may move one of them to the other's checker, and the result
// changed from run to run; without stealing it is the placement's in every run (notes/typescript-7.1-nightly-ports.md,
// entry 190). The other orders, and every test whose queries or emit run before checking, keep stealing: a file its
// checker has worked on stays there (checkerpool.rs `pin_touched`). The scheduling sweep (`tsrs-test --checkers`)
// keeps stealing for these too.
const NO_WORK_STEALING_TESTS: [(&str, &str); 2] = [
    (
        "checkOrderAwaitedCycle.ts",
        "Where the awaited cycle is reported depends on whether a.ts and b.ts share a checker.",
    ),
    (
        "clonedTypeParameterUnionOrder.ts",
        "The order of the union's members depends on whether a.ts and b.ts share a checker.",
    ),
];

// Why the programs of the test file `basename` are made without work stealing, if they are.
pub fn no_work_stealing_reason(basename: &str) -> Option<&'static str> {
    NO_WORK_STEALING_TESTS.iter().find(|(name, _)| *name == basename).map(|&(_, msg)| msg)
}

// Whether the programs of the test this thread runs may steal work (NO_WORK_STEALING_TESTS).
fn work_stealing() -> bool {
    WORK_STEALING.get()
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
