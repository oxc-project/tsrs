// contentmapper_test.go: program construction with content-mapped files, through a fake content mapper project.

use std::sync::Arc;
use std::sync::Mutex;

use tsrs_ast::{
    Diagnostic, MappedDiagnosticDirective, MappedDiagnosticDirectivePolicy, SourceFile,
    SourceFileParseOptions,
};
use tsrs_contentmapper::{
    self as contentmapper, Definition, Manifest, MappedResult, Mapper, OptionDiagnostic,
    ProjectError, ProjectErrorKind, Request, TransformErrorKind, TransformResultFiles,
};
use tsrs_core::tspath::Path;
use tsrs_core::{
    CompilerOptions, ModuleKind, ModuleResolutionKind, P, ResolutionMode, TextRange, Tristate,
};
use tsrs_diagnostics as diagnostics;
use tsrs_spanmap::{Feature, Kind, Segment};
use tsrs_tsoptions::{ParsedCommandLine, new_parsed_command_line, outputpaths};
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_compiler::{
    CompilerHost, Context, Program, ProgramOptions, new_compiler_host, new_program,
};

type TransformFn = dyn for<'db> Fn(
        tsrs_ast::Db<'db>,
        &str,
        &str,
    ) -> Result<TransformResultFiles<'db>, contentmapper::Error>
    + Send
    + Sync;

// contentmapper_test.go:22
struct FakeContentMapperHost {
    transform: Arc<TransformFn>,
}

impl contentmapper::Project for FakeContentMapperHost {
    fn refresh(&self) -> Result<(), contentmapper::Error> {
        Ok(())
    }
    fn identities(&self) -> Result<Vec<String>, contentmapper::Error> {
        Ok(Vec::new())
    }
    fn identity(&self, _mapper: &Mapper) -> Result<String, contentmapper::Error> {
        Ok("test".to_string())
    }
    fn watched_files(&self) -> Result<Vec<String>, contentmapper::Error> {
        Ok(Vec::new())
    }
    fn diagnostics(&self) -> Vec<OptionDiagnostic> {
        Vec::new()
    }
    fn close(&self) -> Result<(), contentmapper::Error> {
        Ok(())
    }
    fn transform<'db>(
        &self,
        db: tsrs_ast::Db<'db>,
        _mapper: &Mapper,
        request: Request<'_>,
    ) -> Result<TransformResultFiles<'db>, contentmapper::Error> {
        (self.transform)(db, request.file_name, request.content)
    }
}

fn fake_host(
    transform: impl for<'db> Fn(
        tsrs_ast::Db<'db>,
        &str,
        &str,
    ) -> Result<TransformResultFiles<'db>, contentmapper::Error>
    + Send
    + Sync
    + 'static,
) -> Arc<dyn contentmapper::Project> {
    Arc::new(FakeContentMapperHost { transform: Arc::new(transform) })
}

fn options(module: ModuleKind, module_resolution: ModuleResolutionKind) -> CompilerOptions {
    CompilerOptions {
        skip_lib_check: Tristate::True,
        module,
        module_resolution,
        ..Default::default()
    }
}

// contentmapper_test.go:37
fn new_content_mapper_program<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    content_mapper_project: Arc<dyn contentmapper::Project>,
    files: &[(&str, &str)],
    root_files: &[&str],
) -> Option<std::sync::Arc<Program<'db>>> {
    new_content_mapper_program_with_options(
        db,
        content_mapper_project,
        files,
        root_files,
        options(ModuleKind::ES_NEXT, ModuleResolutionKind::BUNDLER),
    )
}

// contentmapper_test.go:45 (None is Go's t.Skip when the bundled files are not embedded.)
fn new_content_mapper_program_with_options<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    content_mapper_project: Arc<dyn contentmapper::Project>,
    files: &[(&str, &str)],
    root_files: &[&str],
    options: CompilerOptions,
) -> Option<std::sync::Arc<Program<'db>>> {
    new_content_mapper_program_with_output_extensions(
        db,
        content_mapper_project,
        files,
        root_files,
        options,
        &[],
    )
}

fn new_content_mapper_program_with_output_extensions<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    content_mapper_project: Arc<dyn contentmapper::Project>,
    files: &[(&str, &str)],
    root_files: &[&str],
    options: CompilerOptions,
    output_extensions: &[(&str, &str)],
) -> Option<std::sync::Arc<Program<'db>>> {
    if !bundled::EMBEDDED {
        return None;
    }
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(vfstest::from_map(
        files.iter().map(|&(k, v)| (k, v)),
        false, /*useCaseSensitiveFileNames*/
    )));

    let mut config: ParsedCommandLine = new_parsed_command_line(
        P::new_owned(db, options),
        root_files.iter().map(std::string::ToString::to_string).collect(),
        Vec::new(),
        tsrs_core::tspath::ComparePathsOptions::default(),
    );
    config.parsed_config.content_mappers = vec![Mapper {
        definition: Definition {
            package: "vue".to_string(),
            extensions: vec![".vue".to_string()],
            include: None,
            output_extensions: output_extensions
                .iter()
                .map(|&(source, target)| (source.to_string(), target.to_string()))
                .collect(),
            output_extensions_present: !output_extensions.is_empty(),
            options: String::new(),
        },
        manifest: Manifest {
            name: "vue-mapper".to_string(),
            version: "1.0.0".to_string(),
            ..Default::default()
        },
        ..Default::default()
    }]
    .into();
    let mut opts = ProgramOptions::new(
        db.store_config(config),
        new_compiler_host(
            db,
            "/src",
            fs,
            &bundled::lib_path(),
            None,
            None,
            Some(content_mapper_project),
        ),
    );
    // Load files on the calling goroutine for deterministic diagnostics ordering.
    opts.single_threaded = Tristate::True;
    Some(new_program(db, &tsrs_compiler::Context::default(), opts).unwrap())
}

fn result<'db>(
    text: &str,
    virtual_extension: &str,
    mappings: Arc<tsrs_spanmap::SpanMap>,
) -> TransformResultFiles<'db> {
    TransformResultFiles {
        text: text.to_string(),
        virtual_extension: virtual_extension.to_string(),
        mappings: Some(mappings),
        ..Default::default()
    }
}

// contentmapper_test.go:75. The mapper's virtual extension decides the module format: a `.mts` output is ESM even
// though `.vue` itself implies none.
#[test]
fn test_content_mapper_virtual_extension_sets_implied_node_format() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program_with_output_extensions(
        db,
        fake_host(|_db, _, _| Ok(result("export {};", ".mts", tsrs_spanmap::new(&[])))),
        &[("/src/Component.vue", "<template />")],
        &["/src/Component.vue"],
        options(ModuleKind::NODE_NEXT, ModuleResolutionKind::NODE_NEXT),
        &[(".vue", ".mjs")],
    ) else {
        return;
    };

    let file = program.get_source_file("/src/Component.vue").expect("mapped file");
    assert_eq!(
        program.get_source_file_meta_data(file.path()).implied_node_format,
        ResolutionMode::ESM
    );
}

// contentmapper_test.go:97. Every module-format query on a mapped file answers from its virtual file name, so a
// `.vue` file mapped to `.cts` or `.mts` gets the same format (and the same absence of format errors) as a physical
// `.cts` or `.mts` file with the same text.
#[test]
fn test_content_mapper_virtual_extension_determines_module_format() {
    struct Case {
        name: &'static str,
        virtual_extension: &'static str,
        text: &'static str,
        module: ModuleKind,
        module_resolution: ModuleResolutionKind,
        expected_format: ModuleKind,
        expected_diagnostic: i32,
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let tests = [
        Case {
            name: "cts",
            virtual_extension: ".cts",
            text: r#"import type { Foo } from "./dep"; declare const styles: { foo: string }; export = styles;"#,
            module: ModuleKind::ES_NEXT,
            module_resolution: ModuleResolutionKind::NODE10,
            expected_format: ModuleKind::COMMON_JS,
            expected_diagnostic: diagnostics::EXPORT_ASSIGNMENT_CANNOT_BE_USED_WHEN_TARGETING_ECMA_SCRIPT_MODULES_CONSIDER_USING_EXPORT_DEFAULT_OR_ANOTHER_MODULE_FORMAT_INSTEAD.code(),
        },
        Case {
            name: "mts",
            virtual_extension: ".mts",
            text: r#"import type { Foo } from "./dep"; export const value = 1;"#,
            module: ModuleKind::COMMON_JS,
            module_resolution: ModuleResolutionKind::NODE10,
            expected_format: ModuleKind::ES_NEXT,
            expected_diagnostic: diagnostics::A_TOP_LEVEL_EXPORT_MODIFIER_CANNOT_BE_USED_ON_VALUE_DECLARATIONS_IN_A_COMMON_JS_MODULE_WHEN_VERBATIM_MODULE_SYNTAX_IS_ENABLED.code(),
        },
    ];

    for tt in tests {
        let physical_file_name = format!("/src/physical{}", tt.virtual_extension);
        let virtual_extension = tt.virtual_extension;
        let Some(program) = new_content_mapper_program_with_output_extensions(
            db,
            fake_host(move |_db, _, content| {
                Ok(result(content, virtual_extension, tsrs_spanmap::new(&[])))
            }),
            &[
                ("/src/Component.vue", tt.text),
                (&physical_file_name, tt.text),
                ("/src/dep.ts", "export type Foo = {};"),
            ],
            &["/src/Component.vue", &physical_file_name],
            CompilerOptions {
                resolve_package_json_exports: Tristate::True,
                verbatim_module_syntax: Tristate::True,
                ..options(tt.module, tt.module_resolution)
            },
            &[(".vue", tt.virtual_extension)],
        ) else {
            return;
        };

        let mapped_file = program.get_source_file("/src/Component.vue").expect(tt.name);
        assert_eq!(
            mapped_file.virtual_file_name(),
            format!("/src/Component.vue{}", tt.virtual_extension),
            "{}",
            tt.name
        );
        assert_eq!(
            program.get_implied_node_format_for_emit(mapped_file),
            tt.expected_format,
            "{}",
            tt.name
        );
        assert_eq!(
            program.get_emit_module_format_of_file(mapped_file),
            tt.expected_format,
            "{}",
            tt.name
        );
        assert_eq!(
            program.get_default_resolution_mode_for_file(mapped_file),
            tt.expected_format,
            "{}",
            tt.name
        );

        let imports = mapped_file.imports();
        assert_eq!(imports.len(), 1, "{}", tt.name);
        assert_eq!(
            program.get_mode_for_usage_location(mapped_file, imports[0]),
            tt.expected_format,
            "{}",
            tt.name
        );
        assert_eq!(
            program.get_emit_syntax_for_usage_location(mapped_file, imports[0]),
            tt.expected_format,
            "{}",
            tt.name
        );

        let ctx = Context::default();
        let mapped_diagnostic_codes: Vec<i32> = program
            .get_semantic_diagnostics(&ctx, Some(mapped_file))
            .iter()
            .map(|diagnostic| diagnostic.code())
            .collect();
        assert!(
            !mapped_diagnostic_codes.contains(&tt.expected_diagnostic),
            "{}: mapped file has the format diagnostic: {mapped_diagnostic_codes:?}",
            tt.name
        );

        let physical_file = program.get_source_file(&physical_file_name).expect(tt.name);
        let physical_diagnostic_codes: Vec<i32> = program
            .get_semantic_diagnostics(&ctx, Some(physical_file))
            .iter()
            .map(|diagnostic| diagnostic.code())
            .collect();
        assert!(
            !physical_diagnostic_codes.contains(&tt.expected_diagnostic),
            "{}: physical file has the format diagnostic: {physical_diagnostic_codes:?}",
            tt.name
        );
    }
}

fn is_module_format_mismatch<'db>(diagnostic: P<'db, Diagnostic<'db>>) -> bool {
    diagnostic.code()
        == diagnostics::THE_CONTENT_MAPPER_0_RETURNED_VIRTUAL_EXTENSION_1_WHOSE_MODULE_FORMAT_DOES_NOT_MATCH_DECLARATION_OUTPUT_2.code()
}

// contentmapper_test.go:180. A mapped file's virtual extension must give the module format of its declaration
// output (named by the output extension and placed in the output directory's package.json scope); otherwise the
// file gets a syntactic diagnostic.
#[test]
fn test_content_mapper_declaration_module_format() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let cases: [(&str, &str, bool); 10] = [
        (".cjs", "Component.d.cts", false),
        (".cts", "Component.d.cts", false),
        (".mjs", "Component.d.mts", false),
        (".mts", "Component.d.mts", false),
        (".custom.mjs", "Component.custom.d.mts", false),
        (".custom.cts", "Component.custom.d.cts", false),
        (".js", "Component.d.ts", false),
        ("", "Component.d.vue.ts", false),
        (".js", "Component.d.ts", true),
        ("", "Component.d.vue.ts", true),
    ];
    // Go runs the cases in parallel (t.Parallel); each output extension gets a thread here.
    std::thread::scope(|scope| {
        for (output_extension, declaration_name, different_package_scope) in cases {
            scope.spawn(move || {
                for package_type in ["module", "commonjs"] {
                    for virtual_extension in
                        [".cts", ".cjs", ".mts", ".mjs", ".ts", ".tsx", ".js", ".jsx"]
                    {
                        let mut name =
                            format!("{output_extension}/{package_type}/{virtual_extension}");
                        if different_package_scope {
                            name += "/different-output-package";
                        }
                        let output_package_type = if different_package_scope {
                            if package_type == "module" { "commonjs" } else { "module" }
                        } else {
                            package_type
                        };
                        let output_extensions: &[(&str, &str)] = if output_extension.is_empty() {
                            &[]
                        } else {
                            &[(".vue", output_extension)]
                        };
                        let source_package_json = format!(r#"{{"type":"{package_type}"}}"#);
                        let output_package_json = format!(r#"{{"type":"{output_package_type}"}}"#);
                        let Some(program) = new_content_mapper_program_with_output_extensions(
                            db,
                            fake_host(move |_db, _, _| {
                                Ok(result(
                                    "export const value = 1;",
                                    virtual_extension,
                                    tsrs_spanmap::new(&[]),
                                ))
                            }),
                            &[
                                ("/src/package.json", &source_package_json),
                                ("/dist/package.json", &output_package_json),
                                ("/src/Component.vue", "<template />"),
                            ],
                            &["/src/Component.vue"],
                            CompilerOptions {
                                declaration: Tristate::True,
                                out_dir: "/dist".to_string(),
                                rewrite_relative_import_extensions: Tristate::True,
                                ..options(ModuleKind::NODE_NEXT, ModuleResolutionKind::NODE_NEXT)
                            },
                            output_extensions,
                        ) else {
                            return;
                        };
                        let file = program.get_source_file("/src/Component.vue").expect(&name);
                        let declaration_path = format!("/dist/{declaration_name}");
                        let expected_mode = tsrs_ast::get_implied_node_format_for_file(
                            &declaration_path,
                            output_package_type,
                        );
                        let virtual_mode = tsrs_ast::get_implied_node_format_for_file(
                            &format!("/src/Component.vue{virtual_extension}"),
                            package_type,
                        );
                        let file_diagnostics =
                            program.get_syntactic_diagnostics(&Context::default(), Some(file));
                        if virtual_mode == expected_mode {
                            assert_eq!(file_diagnostics.len(), 0, "{name}: {file_diagnostics:?}");
                            assert_eq!(
                                program.get_source_file_meta_data(file.path()).implied_node_format,
                                expected_mode,
                                "{name}"
                            );
                            let paths = outputpaths::get_output_paths_for(
                                file,
                                &program.options(),
                                program.as_ref(),
                                outputpaths::ForceEmitPaths { dts: true, ..Default::default() },
                            );
                            assert_eq!(paths.declaration_file_path(), declaration_path, "{name}");
                            assert_eq!(
                                outputpaths::get_output_declaration_file_name_worker(
                                    file.file_name(),
                                    &program.options(),
                                    program.as_ref(),
                                ),
                                declaration_path,
                                "{name}"
                            );
                        } else {
                            assert_eq!(file_diagnostics.len(), 1, "{name}: {file_diagnostics:?}");
                            assert!(is_module_format_mismatch(file_diagnostics[0]), "{name}");
                            assert_eq!(file.text(), "export const value = 1;", "{name}");
                        }
                    }
                }
            });
        }
    });
}

// contentmapper_test.go:253. A mapped file parsed as JSON has no declaration output, so it is never checked
// against one.
#[test]
fn test_content_mapper_declaration_module_format_skips_json() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for package_type in ["module", "commonjs"] {
        let source_package_json = format!(r#"{{"type":"{package_type}"}}"#);
        let Some(program) = new_content_mapper_program_with_options(
            db,
            fake_host(|_db, _, _| Ok(result(r#"{"value":1}"#, ".json", tsrs_spanmap::new(&[])))),
            &[("/src/package.json", &source_package_json), ("/src/Component.vue", "<template />")],
            &["/src/Component.vue"],
            CompilerOptions {
                module: ModuleKind::NODE_NEXT,
                module_resolution: ModuleResolutionKind::NODE_NEXT,
                resolve_json_module: Tristate::True,
                declaration: Tristate::True,
                out_dir: "/dist".to_string(),
                ..Default::default()
            },
        ) else {
            return;
        };
        let file = program.get_source_file("/src/Component.vue").expect(package_type);
        assert!(tsrs_ast::is_json_source_file(file), "{package_type}");
        assert_eq!(
            program.get_syntactic_diagnostics(&Context::default(), Some(file)).len(),
            0,
            "{package_type}"
        );
        let paths = outputpaths::get_output_paths_for(
            file,
            &program.options(),
            program.as_ref(),
            outputpaths::ForceEmitPaths::default(),
        );
        assert_eq!(paths.declaration_file_path(), "", "{package_type}");
    }
}

// contentmapper_test.go:282. Without Node module resolution the package.json scope still decides the module
// format of `.ts` names, so a `.cts` virtual file under a `"type": "module"` output is a mismatch.
#[test]
fn test_content_mapper_declaration_module_format_without_node_resolution() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for module_resolution in [ModuleResolutionKind::BUNDLER, ModuleResolutionKind::NODE10] {
        for virtual_extension in [".ts", ".mts", ".cts"] {
            let name = format!("{module_resolution:?}/{virtual_extension}");
            let Some(program) = new_content_mapper_program_with_options(
                db,
                fake_host(move |_db, _, _| {
                    Ok(result("export const value = 1;", virtual_extension, tsrs_spanmap::new(&[])))
                }),
                &[
                    ("/src/package.json", r#"{"type":"module"}"#),
                    ("/dist/package.json", r#"{"type":"module"}"#),
                    ("/src/Component.vue", "<template />"),
                ],
                &["/src/Component.vue"],
                CompilerOptions {
                    module: ModuleKind::ES_NEXT,
                    module_resolution,
                    out_dir: "/dist".to_string(),
                    ..Default::default()
                },
            ) else {
                return;
            };
            let file = program.get_source_file("/src/Component.vue").expect(&name);
            let file_diagnostics =
                program.get_syntactic_diagnostics(&Context::default(), Some(file));
            if virtual_extension == ".cts" {
                assert_eq!(file_diagnostics.len(), 1, "{name}: {file_diagnostics:?}");
                assert!(is_module_format_mismatch(file_diagnostics[0]), "{name}");
            } else {
                assert_eq!(file_diagnostics.len(), 0, "{name}: {file_diagnostics:?}");
                assert_eq!(file.text(), "export const value = 1;", "{name}");
            }
        }
    }
}

// contentmapper_test.go:316
struct MissingContentMappedCompilerHost<'db> {
    inner: Arc<dyn CompilerHost<'db> + 'db>,
}

impl<'db> CompilerHost<'db> for MissingContentMappedCompilerHost<'db> {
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
        self.inner.get_source_file(opts)
    }
    // contentmapper_test.go:320
    fn get_content_mapped_source_files(
        &self,
        _parse_options: SourceFileParseOptions,
        _mapper: &Mapper,
    ) -> Result<contentmapper::SourceFiles<'db>, contentmapper::Error> {
        Ok(contentmapper::SourceFiles::default())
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

// contentmapper_test.go:324. A content-mapped file the host cannot produce stays out of the program.
#[test]
fn test_content_mapper_missing_source_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
        [("/src/Component.vue", "export {};")],
        true, /*useCaseSensitiveFileNames*/
    ));
    let mut config = new_parsed_command_line(
        P::new_owned(db, CompilerOptions { no_lib: Tristate::True, ..Default::default() }),
        vec!["/src/Component.vue".to_string()],
        Vec::new(),
        tsrs_core::tspath::ComparePathsOptions::default(),
    );
    config.parsed_config.content_mappers = vec![Mapper {
        definition: Definition {
            package: "vue".to_string(),
            extensions: vec![".vue".to_string()],
            ..Default::default()
        },
        manifest: Manifest {
            name: "vue-mapper".to_string(),
            version: "1.0.0".to_string(),
            ..Default::default()
        },
        ..Default::default()
    }]
    .into();
    let program = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(
            db.store_config(config),
            Arc::new(MissingContentMappedCompilerHost {
                inner: new_compiler_host(db, "/", fs, "/", None, None, None),
            }),
        ),
    )
    .unwrap();
    assert!(program.get_source_file("/src/Component.vue").is_none());
}

// contentmapper_test.go:336. The declaration output a mapped file is checked against is placed under the common
// source directory of all program files (`/` here), so `/shared/Component.vue` declares into `/dist/shared`.
#[test]
fn test_content_mapper_declaration_module_format_uses_emit_root() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for virtual_extension in [".ts", ".mts"] {
        for output_package_type in ["module", "commonjs"] {
            let name = format!("{virtual_extension}/{output_package_type}");
            let output_package_json = format!(r#"{{"type":"{output_package_type}"}}"#);
            let Some(program) = new_content_mapper_program_with_options(
                db,
                fake_host(move |_db, _, _| {
                    Ok(result("export const value = 1;", virtual_extension, tsrs_spanmap::new(&[])))
                }),
                &[
                    ("/src/main.ts", r#"import "../shared/Component.vue";"#),
                    ("/shared/Component.vue", "<template />"),
                    ("/shared/package.json", r#"{"type":"commonjs"}"#),
                    ("/dist/shared/package.json", &output_package_json),
                ],
                &["/src/main.ts"],
                CompilerOptions {
                    declaration: Tristate::True,
                    out_dir: "/dist".to_string(),
                    ..options(ModuleKind::NODE_NEXT, ModuleResolutionKind::NODE_NEXT)
                },
            ) else {
                return;
            };
            let file = program.get_source_file("/shared/Component.vue").expect(&name);
            let paths = outputpaths::get_output_paths_for(
                file,
                &program.options(),
                program.as_ref(),
                outputpaths::ForceEmitPaths { dts: true, ..Default::default() },
            );
            assert_eq!(paths.declaration_file_path(), "/dist/shared/Component.d.vue.ts", "{name}");
            let file_diagnostics =
                program.get_syntactic_diagnostics(&Context::default(), Some(file));
            let expect_mismatch =
                (virtual_extension == ".mts") != (output_package_type == "module");
            assert_eq!(
                file_diagnostics.len(),
                usize::from(expect_mismatch),
                "{name}: {file_diagnostics:?}"
            );
            if expect_mismatch {
                assert!(is_module_format_mismatch(file_diagnostics[0]), "{name}");
            }
        }
    }
}

// contentmapper_test.go:95. A mapped diagnostic directive suppresses the file's diagnostics, but a missing global
// type that checking the file discovers is still reported once with the file's incremental diagnostics; an
// `expect` directive that suppressed nothing in the file reports the mapper's unused-directive diagnostic.
#[test]
fn test_content_mapper_directives_preserve_incremental_globals() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for policy in [MappedDiagnosticDirectivePolicy::Ignore, MappedDiagnosticDirectivePolicy::Expect]
    {
        const TEXT: &str = "export function values() { function* generator() { yield 1; } }";
        let Some(program) = new_content_mapper_program_with_options(
            db,
            fake_host(move |_db, _, content| {
                // The virtual source is unchanged; the directive covers the entire file, including offset zero.
                let len =
                    u32::try_from(content.len()).expect("test content fits in a source position");
                Ok(TransformResultFiles {
                    text: content.to_string(),
                    virtual_extension: ".ts".to_string(),
                    mappings: Some(tsrs_spanmap::new(&[Segment {
                        original_end: len,
                        virtual_end: len,
                        kind: Kind::VERBATIM,
                        features: Feature::All,
                        ..Default::default()
                    }])),
                    diagnostic_directives: vec![MappedDiagnosticDirective {
                        virtual_range: TextRange::new(0, len),
                        original_range: TextRange::new(0, len),
                        policy,
                        source: "vue".into(),
                        unused_code: 2578,
                        unused_message_text: "Unused mapped expect directive.".into(),
                    }],
                    ..Default::default()
                })
            }),
            &[("/src/Component.vue", TEXT)],
            &["/src/Component.vue"],
            CompilerOptions {
                lib: Some(vec!["lib.es5.d.ts".to_string()]),
                ..options(ModuleKind::ES_NEXT, ModuleResolutionKind::BUNDLER)
            },
        ) else {
            return;
        };
        let ctx = Context::default();
        assert_eq!(program.get_global_diagnostics(&ctx).len(), 0);
        let file = program.get_source_file("/src/Component.vue").unwrap();
        let diags =
            program.get_semantic_diagnostics_for_incremental(&ctx, &[file]).remove(&file).unwrap();
        let (mut globals, mut unused) = (0, 0);
        for diag in diags {
            if diag.file().is_none() {
                assert_eq!(diag.code(), diagnostics::CANNOT_FIND_GLOBAL_TYPE_0.code());
                assert_eq!(diag.message_args()[0], "IterableIterator");
                globals += 1;
            } else {
                assert_eq!(diag.file(), Some(file));
                assert_eq!(diag.source(), "vue");
                assert_eq!(diag.code(), 2578);
                unused += 1;
            }
        }
        assert_eq!(globals, 1, "{policy:?}");
        assert_eq!(
            unused,
            i32::from(policy == MappedDiagnosticDirectivePolicy::Expect),
            "{policy:?}"
        );
    }
}

fn supplemental_host() -> Arc<dyn contentmapper::Project> {
    fake_host(|_db, _, _| {
        Ok(TransformResultFiles {
            supplemental: vec![MappedResult {
                text: "export {};".to_string(),
                virtual_extension: ".mts".to_string(),
                mappings: Some(tsrs_spanmap::new(&[])),
                diagnostic_directives: Vec::new(),
            }],
            ..result("export {};", ".ts", tsrs_spanmap::new(&[]))
        })
    })
}

fn composite_options() -> CompilerOptions {
    CompilerOptions {
        composite: Tristate::True,
        ..options(ModuleKind::ES_NEXT, ModuleResolutionKind::BUNDLER)
    }
}

fn is_unlisted_file_diagnostic<'db>(diagnostic: P<'db, Diagnostic<'db>>) -> bool {
    diagnostic.code()
        == diagnostics::FILE_0_IS_NOT_LISTED_WITHIN_THE_FILE_LIST_OF_PROJECT_1_PROJECTS_MUST_LIST_ALL_FILES_OR_USE_AN_INCLUDE_PATTERN.code()
}

// contentmapper_test.go:162 "listed canonical root". A composite project lists the canonical `.vue` file; its
// supplemental output is part of that root and must not be reported as an unlisted file.
#[test]
fn test_composite_project_content_mapper_supplemental_roots_listed_canonical_root() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program_with_options(
        db,
        supplemental_host(),
        &[("/src/Component.vue", "<template />")],
        &["/src/Component.vue"],
        composite_options(),
    ) else {
        return;
    };

    let program_diagnostics = collect_content_mapper_diagnostics(&program);
    let has_unlisted_file_diagnostic =
        program_diagnostics.iter().copied().any(is_unlisted_file_diagnostic);
    assert!(
        !has_unlisted_file_diagnostic,
        "supplemental output should be covered by its listed canonical root: {program_diagnostics:?}"
    );
}

// contentmapper_test.go:180 "imported canonical file". A canonical file reached only through an import is not
// listed, and neither is its supplemental output: both are reported.
#[test]
fn test_composite_project_content_mapper_supplemental_roots_imported_canonical_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program_with_options(
        db,
        supplemental_host(),
        &[
            ("/src/index.ts", r#"import "./Component.vue";"#),
            ("/src/Component.vue", "<template />"),
        ],
        &["/src/index.ts"],
        composite_options(),
    ) else {
        return;
    };

    let unlisted_file_diagnostic_count = collect_content_mapper_diagnostics(&program)
        .iter()
        .filter(|d| is_unlisted_file_diagnostic(**d))
        .count();
    assert_eq!(unlisted_file_diagnostic_count, 2);
}

// contentmapper_test.go:200
fn collect_content_mapper_diagnostics<'db>(program: &Program<'db>) -> Vec<P<'db, Diagnostic<'db>>> {
    let ctx = Context::default();
    let mut all = program.get_syntactic_diagnostics(&ctx, None);
    all.extend(program.get_semantic_diagnostics(&ctx, None));
    all.extend(program.get_program_diagnostics());
    all
}

// contentmapper_test.go:209. Overlapping mapping segments are a mapper bug: the import of the mapped file gets
// the dedicated mapping diagnostic instead of a parse of the bad output.
#[test]
fn test_content_mapper_invalid_mappings() {
    const TRANSFORMED: &str = "export const x = 1;\n";
    const ORIGINAL: &str = "<template>x</template>\n";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program(
        db,
        fake_host(|_db, _, _| {
            let mappings = tsrs_spanmap::new(&[
                Segment {
                    virtual_start: 0,
                    virtual_end: 10,
                    original_start: 0,
                    original_end: 0,
                    kind: Kind::ATOM,
                    ..Default::default()
                },
                Segment {
                    virtual_start: 5,
                    virtual_end: u32::try_from(TRANSFORMED.len())
                        .expect("test content fits in a source position"),
                    original_start: 0,
                    original_end: 0,
                    kind: Kind::ATOM,
                    ..Default::default()
                },
            ]);
            Ok(result(TRANSFORMED, ".ts", mappings))
        }),
        &[("/src/app.ts", r#"import "./Component.vue";"#), ("/src/Component.vue", ORIGINAL)],
        &["/src/app.ts"],
    ) else {
        return;
    };
    let program_diagnostics = collect_content_mapper_diagnostics(&program);
    let found = program_diagnostics.iter().any(|diagnostic| {
        diagnostic.code() == diagnostics::THE_CONTENT_MAPPER_0_PRODUCED_OVERLAPPING_OR_OUT_OF_ORDER_POSITION_MAPPINGS_NEAR_VIRTUAL_OFFSET_1.code()
    });
    assert!(found, "expected an invalid mapping diagnostic, got: {program_diagnostics:?}");
}

// contentmapper_test.go:241 "successful synthesized empty file". An empty original whose transform succeeds is a
// mapped file, not a failure stub.
#[test]
fn test_content_mapper_source_file_state_successful_synthesized_empty_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program(
        db,
        fake_host(|_db, _, _| Ok(result("export {};", ".ts", tsrs_spanmap::new(&[])))),
        &[("/src/empty.vue", "")],
        &["/src/empty.vue"],
    ) else {
        return;
    };
    let file = program.get_source_file("/src/empty.vue").expect("mapped file");
    assert_eq!(file.original_text(), "");
    assert_eq!(file.content_mapper(), "vue-mapper@1.0.0");
    assert!(!file.is_content_mapper_failure_stub());
}

// contentmapper_test.go:255 "failed transform". The file stays in the program as an empty stub that keeps the
// original text and the mapper's identity.
#[test]
fn test_content_mapper_source_file_state_failed_transform() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program(
        db,
        fake_host(|_db, _, _| Err(contentmapper::Error::Other("failed".to_string()))),
        &[("/src/fail.vue", "original")],
        &["/src/fail.vue"],
    ) else {
        return;
    };
    let file = program.get_source_file("/src/fail.vue").expect("stub file");
    assert_eq!(file.original_text(), "original");
    assert_eq!(file.content_mapper(), "vue-mapper@1.0.0");
    assert!(file.is_content_mapper_failure_stub());
}

// contentmapper_test.go:269 "project error is localized". A project error behind a transform error is reported
// with its own message in the failure's chain, not as a generic transform failure.
#[test]
fn test_content_mapper_source_file_state_project_error_is_localized() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program(
        db,
        fake_host(|_db, _, _| {
            Err(contentmapper::new_transform_error(
                TransformErrorKind::Project,
                Some(ProjectError { kind: ProjectErrorKind::MalformedResponse }.into()),
            )
            .into())
        }),
        &[("/src/fail.vue", "original")],
        &["/src/fail.vue"],
    ) else {
        return;
    };
    let program_diagnostics = collect_content_mapper_diagnostics(&program);
    let found = program_diagnostics.iter().any(|diagnostic| {
        diagnostic
            .message_chain()
            .iter()
            .any(|message| message.code() == diagnostics::THE_CONTENT_MAPPER_RETURNED_A_PROJECT_RESPONSE_THAT_COULD_NOT_BE_DECODED.code())
    });
    assert!(
        found,
        "expected a localized project response diagnostic, got: {program_diagnostics:?}"
    );
}

// contentmapper_test.go:288. Each invalid project response has its own message (code and text).
#[test]
fn test_content_mapper_project_error_diagnostics() {
    for (kind, code, message_text) in [
        (
            ProjectErrorKind::MissingConfigIdentity,
            diagnostics::THE_CONTENT_MAPPER_DID_NOT_RETURN_CONFIG_IDENTITY_WHICH_IS_REQUIRED_WHEN_THE_CONTENT_MAPPER_HAS_DYNAMIC_CONFIG_COLON_TRUE_IN_ITS_PACKAGE_JSON.code(),
            r#"The content mapper did not return 'configIdentity', which is required when the content mapper has '"dynamicConfig": true' in its package.json."#,
        ),
        (
            ProjectErrorKind::UnexpectedConfigIdentity,
            diagnostics::THE_CONTENT_MAPPER_RETURNED_CONFIG_IDENTITY_WHICH_IS_ONLY_ALLOWED_WHEN_IT_DECLARES_DYNAMIC_CONFIG_COLON_TRUE_IN_ITS_PACKAGE_JSON.code(),
            r#"The content mapper returned 'configIdentity', which is only allowed when it declares '"dynamicConfig": true' in its package.json."#,
        ),
        (
            ProjectErrorKind::UnexpectedWatchedFiles,
            diagnostics::THE_CONTENT_MAPPER_RETURNED_WATCHED_FILES_WHICH_IS_ONLY_ALLOWED_WHEN_IT_DECLARES_DYNAMIC_CONFIG_COLON_TRUE_IN_ITS_PACKAGE_JSON.code(),
            r#"The content mapper returned 'watchedFiles', which is only allowed when it declares '"dynamicConfig": true' in its package.json."#,
        ),
    ] {
        let message = tsrs_compiler::content_mapper_project_error_diagnostic(&ProjectError { kind }.into());
        assert_eq!(message.code(), code);
        assert_eq!(message.localize(&[]), message_text);
    }
}

// The exact-source Go compiler's contentMapperOutputExtensions baseline rewrites static imports in both JavaScript
// and declarations, and passes custom extensions to the dynamic-import helper.
#[test]
fn content_mapper_output_extensions_rewrite_emit_and_declarations() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program_with_output_extensions(
        db,
        fake_host(|_db, _, _| {
            Ok(result(
                "export interface CardProps { title: string }\nexport const Card = (props: CardProps) => props.title;\n",
                ".ts",
                tsrs_spanmap::new(&[]),
            ))
        }),
        &[
            ("/src/Component.vue", "<template />"),
            (
                "/src/main.ts",
                "export { Card } from './Component.vue';\nexport type { CardProps } from './Component.vue';\nconst path = './Component.vue';\nvoid import(path);\nexport async function load() { return import('./Component.vue'); }\n",
            ),
        ],
        &["/src/main.ts", "/src/Component.vue"],
        CompilerOptions {
            target: tsrs_core::ScriptTarget::ES_NEXT,
            rewrite_relative_import_extensions: Tristate::True,
            declaration: Tristate::True,
            ..options(ModuleKind::PRESERVE, ModuleResolutionKind::BUNDLER)
        },
        &[(".vue", ".js")],
    ) else {
        return;
    };

    let written = Mutex::new(Vec::<(String, String)>::new());
    let write_file = |name: &str, body: &str, _: &mut tsrs_compiler::WriteFileData| {
        written.lock().unwrap().push((name.to_string(), body.to_string()));
        Ok(())
    };
    let emitted = program
        .emit(
            &Context::default(),
            &tsrs_compiler::EmitOptions { write_file: Some(&write_file), ..Default::default() },
        )
        .unwrap();
    assert!(!emitted.emit_skipped, "{:#?}", emitted.diagnostics);
    let written = written.lock().unwrap();
    let main_js = written.iter().find(|(name, _)| name.ends_with("main.js")).unwrap().1.as_str();
    let main_dts = written.iter().find(|(name, _)| name.ends_with("main.d.ts")).unwrap().1.as_str();
    assert!(main_js.contains("from './Component.js'"), "{main_js}");
    assert!(main_js.contains("import('./Component.js')"), "{main_js}");
    assert!(
        main_js
            .contains("__rewriteRelativeImportExtension(path, false, { \".vue\": \".js\" }, true)"),
        "{main_js}"
    );
    assert!(main_dts.contains("from './Component.js'"), "{main_dts}");
    assert!(main_dts.contains("import(\"./Component.js\")"), "{main_dts}");
}

// Go's output-path collision check includes external output files, even when the mapped source has no JS emit.
#[test]
fn content_mapper_output_extension_collision_is_reported() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program_with_output_extensions(
        db,
        fake_host(|_db, _, _| Ok(result("export const Card = 1;", ".ts", tsrs_spanmap::new(&[])))),
        &[("/src/Card.vue", "<template />"), ("/src/Card.ts", "export const Card = 2;")],
        &["/src/Card.vue", "/src/Card.ts"],
        options(ModuleKind::ES_NEXT, ModuleResolutionKind::BUNDLER),
        &[(".vue", ".js")],
    ) else {
        return;
    };

    let diagnostics = program.get_program_diagnostics();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code()
                == diagnostics::CANNOT_WRITE_FILE_0_BECAUSE_IT_WOULD_BE_OVERWRITTEN_BY_MULTIPLE_INPUT_FILES.code()
        }),
        "expected the external output collision diagnostic: {diagnostics:#?}"
    );
}

// A path ending in a mapped extension can resolve to a directory; rewriting that specifier would change the target.
#[test]
fn content_mapper_output_extension_unsafe_directory_rewrite_is_reported() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let Some(program) = new_content_mapper_program_with_output_extensions(
        db,
        fake_host(|_db, _, _| Ok(result("export {};", ".ts", tsrs_spanmap::new(&[])))),
        &[
            ("/src/components.vue/index.ts", "export const directory = 1;"),
            (
                "/src/main.ts",
                "import { directory } from './components.vue';\nconsole.log(directory);\n",
            ),
        ],
        &["/src/main.ts"],
        CompilerOptions {
            target: tsrs_core::ScriptTarget::ES_NEXT,
            rewrite_relative_import_extensions: Tristate::True,
            allow_arbitrary_extensions: Tristate::True,
            ..options(ModuleKind::PRESERVE, ModuleResolutionKind::BUNDLER)
        },
        &[(".vue", ".js")],
    ) else {
        return;
    };

    let diagnostics = collect_content_mapper_diagnostics(&program);
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code()
                == diagnostics::THIS_RELATIVE_IMPORT_PATH_IS_UNSAFE_TO_REWRITE_BECAUSE_IT_LOOKS_LIKE_A_FILE_NAME_BUT_ACTUALLY_RESOLVES_TO_0.code()
        }),
        "expected an unsafe extension rewrite diagnostic: {diagnostics:#?}"
    );
}

fn include(specs: &[&str]) -> Vec<String> {
    specs.iter().map(ToString::to_string).collect()
}

fn include_mapper(
    package: &str,
    name: &str,
    extensions: &[&str],
    include: Option<Vec<String>>,
    output_extensions: &[(&str, &str)],
) -> Mapper {
    Mapper {
        definition: Definition {
            package: package.to_string(),
            extensions: extensions.iter().map(ToString::to_string).collect(),
            include,
            output_extensions: output_extensions
                .iter()
                .map(|&(source, target)| (source.to_string(), target.to_string()))
                .collect(),
            output_extensions_present: !output_extensions.is_empty(),
            options: String::new(),
        },
        manifest: Manifest { name: name.to_string(), ..Default::default() },
        ..Default::default()
    }
}

// Go `tsoptions.NewParsedCommandLine(options, rootFiles, nil, baseDirectory, CaseSensitive)` with its content mappers
// replaced, and `compiler.NewProgram` over `compiler.NewCompilerHost(fs, "/", nil, nil, host)` single-threaded.
fn include_program<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    fs: &Arc<dyn FS>,
    options: CompilerOptions,
    root_files: &[&str],
    base_directory: &str,
    mappers: Vec<Mapper>,
    host: Option<Arc<dyn contentmapper::Project>>,
) -> std::sync::Arc<Program<'db>> {
    let mut config = new_parsed_command_line(
        P::new_owned(db, options),
        root_files.iter().map(ToString::to_string).collect(),
        Vec::new(),
        tsrs_core::tspath::ComparePathsOptions {
            current_directory: base_directory.to_string(),
            use_case_sensitive_file_names: true,
        },
    );
    config.parsed_config.content_mappers = mappers.into();
    let mut opts = ProgramOptions::new(
        db.store_config(config),
        new_compiler_host(db, base_directory, Arc::clone(fs), "/", None, None, host),
    );
    opts.single_threaded = Tristate::True;
    new_program(db, &tsrs_compiler::Context::default(), opts).unwrap()
}

fn verbatim_host() -> Arc<dyn contentmapper::Project> {
    fake_host(|_db, _, content| Ok(result(content, ".ts", tsrs_spanmap::new(&[]))))
}

fn emit_to_fs(program: &Program<'_>) {
    program.emit(&Context::default(), &tsrs_compiler::EmitOptions::default());
}

// contentmapper_test.go:76 (Go compares the *Mapper pointers; here the elements of the command line's list.)
#[test]
fn test_content_mapper_symlinked_package() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let logical: &[&str] = &["node_modules/@scope/lib"];
    let real: &[&str] = &["packages/lib"];
    let logical_then_real: &[&str] = &["node_modules/@scope/lib", "packages/lib"];
    let real_then_logical: &[&str] = &["packages/lib", "node_modules/@scope/lib"];
    for (name, include_specs, want_filtered, preserve_symlinks, no_fallback) in [
        ("logical include", Some(logical), false, false, false),
        ("unchanged association", None, false, false, false),
        ("realpath mapper", Some(real), true, false, false),
        ("sole realpath mapper", Some(real), true, false, true),
        ("logical then real include", Some(logical_then_real), true, false, false),
        ("real then logical include", Some(real_then_logical), true, false, false),
        ("preserved logical include", Some(logical), true, true, false),
        ("sole preserved logical include", Some(logical), true, true, true),
        ("preserved real include", Some(real), false, true, false),
    ] {
        // A root and both package and relative imports must share the same loaded path.
        let (data_path, direct_import) = if preserve_symlinks {
            ("/project/node_modules/@scope/lib/data.vue", "./node_modules/@scope/lib/data.vue")
        } else {
            ("/project/packages/lib/data.vue", "./packages/lib/data.vue")
        };
        let main = format!(
            r#"import {{ value }} from "@scope/lib/data.vue"; import {{ value as direct }} from "{direct_import}"; export {{ value, direct }};"#
        );
        let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
            [
                ("/project/main.ts", vfstest::MapFile::from(main.as_str())),
                ("/project/node_modules/@scope/lib", vfstest::symlink("/project/packages/lib")),
                (
                    "/project/packages/lib/package.json",
                    vfstest::MapFile::from(r#"{"name": "@scope/lib", "version": "1.0.0"}"#),
                ),
                ("/project/packages/lib/data.vue", vfstest::MapFile::from("<template />")),
            ],
            true,
        ));
        let mut mappers = Vec::new();
        if !no_fallback {
            mappers.push(include_mapper("fallback", "fallback", &[".vue"], None, &[]));
        }
        let mut expected = 0;
        if let Some(specs) = include_specs {
            mappers.push(include_mapper(
                "filtered",
                "filtered",
                &[".vue"],
                Some(include(specs)),
                &[],
            ));
            if want_filtered {
                expected = mappers.len() - 1;
            }
        }
        let program = include_program(
            db,
            &fs,
            CompilerOptions {
                no_lib: Tristate::True,
                module: ModuleKind::PRESERVE,
                module_resolution: ModuleResolutionKind::BUNDLER,
                preserve_symlinks: tsrs_core::bool_to_tristate(preserve_symlinks),
                ..Default::default()
            },
            &["/project/main.ts", data_path],
            "/project",
            mappers,
            Some(fake_host(|_db, _, _| {
                Ok(result("export const value = 1;", ".ts", tsrs_spanmap::new(&[])))
            })),
        );
        assert_eq!(program.source_files().len(), 2, "{name}");
        assert_eq!(program.duplicate_source_files().len(), 0, "{name}");
        let file = program.get_source_file(data_path).expect(name);
        assert_eq!(file.text(), "export const value = 1;", "{name}");
        assert!(
            std::ptr::eq(
                program.get_content_mapper(file).unwrap(),
                &raw const program.command_line().content_mappers()[expected]
            ),
            "{name}"
        );
        assert_eq!(
            program.content_mapper_extension_for_file_name(file.file_name()),
            ".vue",
            "{name}"
        );
        let main = program.get_source_file("/project/main.ts").unwrap();
        assert_eq!(
            program.get_semantic_diagnostics(&Context::default(), Some(main)).len(),
            0,
            "{name}"
        );
    }
}

// contentmapper_test.go:150
#[test]
fn test_content_mapper_symlinked_package_declaration_fallback() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    // The include matches only the symlink path, but the package import loads the realpath,
    // so resolution must fall back to the declaration file.
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
        [
            (
                "/project/main.ts",
                vfstest::MapFile::from(
                    r#"import { value } from "@scope/lib/data.vue"; export const n: number = value;"#,
                ),
            ),
            ("/project/node_modules/@scope/lib", vfstest::symlink("/project/packages/lib")),
            (
                "/project/packages/lib/package.json",
                vfstest::MapFile::from(r#"{"name": "@scope/lib", "version": "1.0.0"}"#),
            ),
            ("/project/packages/lib/data.vue", vfstest::MapFile::from("<template />")),
            (
                "/project/packages/lib/data.d.vue.ts",
                vfstest::MapFile::from("export declare const value: number;"),
            ),
        ],
        true,
    ));
    let program = include_program(
        db,
        &fs,
        CompilerOptions {
            no_lib: Tristate::True,
            module: ModuleKind::PRESERVE,
            module_resolution: ModuleResolutionKind::BUNDLER,
            allow_arbitrary_extensions: Tristate::True,
            ..Default::default()
        },
        &["/project/main.ts"],
        "/project",
        vec![include_mapper(
            "filtered",
            "filtered",
            &[".vue"],
            Some(include(&["node_modules/@scope/lib"])),
            &[],
        )],
        Some(fake_host(|_db, file_name, _| panic!("unexpected transform of {file_name}"))),
    );
    assert!(program.get_source_file("/project/packages/lib/data.d.vue.ts").is_some());
    assert!(program.get_source_file("/project/packages/lib/data.vue").is_none());
    assert_eq!(program.get_program_diagnostics().len(), 0);
    let main = program.get_source_file("/project/main.ts").unwrap();
    assert_eq!(program.get_semantic_diagnostics(&Context::default(), Some(main)).len(), 0);
}

// contentmapper_test.go:142
#[test]
fn test_content_mapper_relative_symlinked_directory() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    // Root discovery and the relative import must both retain src/linked rather than its realpath.
    for filtered in [false, true] {
        let config_text = format!(
            r#"{{
					"compilerOptions": {{"noLib": true, "module": "preserve", "moduleResolution": "bundler"}},
					"include": ["src"],
					"contentMappers": [{{"package": "mapper", "extensions": [".vue"]{}}}]
				}}"#,
            if filtered { r#", "include": ["src"]"# } else { "" }
        );
        let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
            [
                ("/project/tsconfig.json", vfstest::MapFile::from(config_text.as_str())),
                (
                    "/project/node_modules/mapper/package.json",
                    vfstest::MapFile::from(
                        r#"{
					"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"]}}
				}"#,
                    ),
                ),
                (
                    "/project/src/main.ts",
                    vfstest::MapFile::from(
                        r#"import { value } from "./linked/data.vue"; export { value };"#,
                    ),
                ),
                ("/project/src/linked", vfstest::symlink("/project/shared")),
                ("/project/shared/data.vue", vfstest::MapFile::from("<template />")),
            ],
            true,
        ));
        let parse_host = tsrs_tsoptions::tsoptionstest::VfsParseConfigHost {
            vfs: Arc::clone(&fs),
            current_directory: "/".to_string(),
        };
        let (config, errors) = tsrs_tsoptions::get_parsed_command_line_of_config_file(
            db,
            "/project/tsconfig.json",
            Some(&CompilerOptions { run_external_code: Tristate::True, ..Default::default() }),
            None,
            &parse_host,
            None,
        );
        let config = config.unwrap();
        assert_eq!(errors.len(), 0, "filtered={filtered}");
        assert_eq!(config.errors.len(), 0, "filtered={filtered}: {:?}", config.errors);
        assert!(config.file_names().iter().any(|f| f == "/project/src/linked/data.vue"));
        let mut opts = ProgramOptions::new(
            db.store_config(config),
            new_compiler_host(
                db,
                "/project",
                Arc::clone(&fs),
                "/",
                None,
                None,
                Some(fake_host(|_db, _, _| {
                    Ok(result("export const value = 1;", ".ts", tsrs_spanmap::new(&[])))
                })),
            ),
        );
        opts.single_threaded = Tristate::True;
        let program = new_program(db, &tsrs_compiler::Context::default(), opts).unwrap();
        assert_eq!(program.source_files().len(), 2, "filtered={filtered}");
        assert_eq!(program.duplicate_source_files().len(), 0, "filtered={filtered}");
        assert!(program.get_source_file("/project/shared/data.vue").is_none());
        let file = program.get_source_file("/project/src/linked/data.vue").unwrap();
        assert_eq!(file.text(), "export const value = 1;");
        assert!(std::ptr::eq(
            program.get_content_mapper(file).unwrap(),
            &raw const program.command_line().content_mappers()[0]
        ));
        let main = program.get_source_file("/project/src/main.ts").unwrap();
        assert_eq!(program.get_semantic_diagnostics(&Context::default(), Some(main)).len(), 0);
    }
}

// contentmapper_test.go:188
#[test]
fn test_content_mapper_dynamic_rewrite_validation() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let filtered: &[&str] = &["**/*.toml"];
    let empty: &[&str] = &[];
    for (name, include_specs, output, disabled, rewrite, want_errors) in [
        ("filtered", Some(filtered), ".js", false, true, 2),
        ("empty include", Some(empty), ".js", false, true, 2),
        ("disabled", Some(filtered), ".js", true, true, 0),
        ("identity", Some(filtered), ".toml", false, true, 0),
        ("unmapped", Some(filtered), "", false, true, 0),
        ("unfiltered", None, ".js", false, true, 0),
        ("rewriting off", Some(filtered), ".js", false, false, 0),
    ] {
        let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
            [
                (
                    "/project/main.ts",
                    "declare const path: string; export const load = import(path);",
                ),
                (
                    "/project/require.js",
                    "/** @param {string} path */ export function load(path) { return require(path); }",
                ),
                (
                    "/project/globals.d.ts",
                    "interface Promise<T> {} declare const Promise: any; declare function require(path: string): unknown;",
                ),
            ],
            true,
        ));
        let output_extensions: &[(&str, &str)] =
            if output.is_empty() { &[] } else { &[(".toml", output)] };
        let program = include_program(
            db,
            &fs,
            CompilerOptions {
                no_lib: Tristate::True,
                allow_js: Tristate::True,
                check_js: Tristate::True,
                module: ModuleKind::PRESERVE,
                target: tsrs_core::ScriptTarget::ES_NEXT,
                out_dir: "/dist".to_string(),
                rewrite_relative_import_extensions: tsrs_core::bool_to_tristate(rewrite),
                disable_dynamic_import_extension_rewriting: tsrs_core::bool_to_tristate(disabled),
                ..Default::default()
            },
            &["/project/main.ts", "/project/require.js", "/project/globals.d.ts"],
            "/project",
            vec![include_mapper(
                "mapper",
                "mapper",
                &[".toml"],
                include_specs.map(include),
                output_extensions,
            )],
            None,
        );
        let mut diags = Vec::new();
        for file_name in ["/project/main.ts", "/project/require.js"] {
            let file = program.get_source_file(file_name).unwrap();
            diags.extend(program.get_semantic_diagnostics(&Context::default(), Some(file)));
        }
        assert_eq!(diags.len(), want_errors, "{name}: {diags:?}");
        for diag in diags {
            assert_eq!(
                diag.code(),
                diagnostics::NON_LITERAL_IMPORT_PATHS_CANNOT_BE_REWRITTEN_WHEN_A_CONTENT_MAPPER_USES_BOTH_INCLUDE_AND_AN_OUTPUT_EXTENSIONS_MAPPING_SET_DISABLE_DYNAMIC_IMPORT_EXTENSION_REWRITING_TO_DISABLE_REWRITING_OF_NON_LITERAL_IMPORT_PATHS.code(),
                "{name}"
            );
        }
    }
}

// contentmapper_test.go:243
#[test]
fn test_content_mapper_runtime_rewrites() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for module_kind in [ModuleKind::PRESERVE, ModuleKind::ES_NEXT, ModuleKind::COMMON_JS] {
        for fallback in [false, true] {
            let name =
                format!("{module_kind:?}/{}", if fallback { "fallback" } else { "filtered" });
            let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
                [
                    (
                        "/project/main.ts",
                        r#"
							export { value } from "./claimed.toml";
							export { other } from "./unclaimed.toml";
							export const load = (path: string) => import(path);
							export const loadClaimed = () => import("./claimed.toml");
						"#,
                    ),
                    ("/project/claimed.toml", "export const value = 1;"),
                    ("/project/unclaimed.toml", "export const other = 2;"),
                    ("/project/unclaimed.d.toml.ts", "export declare const other: 2;"),
                ],
                true,
            ));
            let mut mappers = vec![include_mapper(
                "filtered",
                "filtered",
                &[".toml"],
                Some(include(&["claimed.toml"])),
                &[(".toml", ".js")],
            )];
            if fallback {
                mappers.push(include_mapper(
                    "fallback",
                    "fallback",
                    &[".toml"],
                    None,
                    &[(".toml", ".js")],
                ));
            }
            let program = include_program(
                db,
                &fs,
                CompilerOptions {
                    no_lib: Tristate::True,
                    declaration: Tristate::True,
                    rewrite_relative_import_extensions: Tristate::True,
                    module: module_kind,
                    module_resolution: ModuleResolutionKind::BUNDLER,
                    out_dir: "/dist".to_string(),
                    allow_arbitrary_extensions: Tristate::True,
                    ..Default::default()
                },
                &["/project/main.ts"],
                "/project",
                mappers,
                Some(verbatim_host()),
            );
            emit_to_fs(&program);
            let js = fs.read_file("/dist/main.js").expect(&name);
            assert!(js.contains(r#""./claimed.js""#), "{name}: {js}");
            assert!(
                js.contains(if fallback { r#""./unclaimed.js""# } else { r#""./unclaimed.toml""# }),
                "{name}: {js}"
            );
            assert!(js.contains("__rewriteRelativeImportExtension(path"), "{name}: {js}");
            assert_eq!(js.contains(r#"".toml""#), fallback, "{name}: {js}");
            let dts = fs.read_file("/dist/main.d.ts").expect(&name);
            assert!(dts.contains(r#""./claimed.js""#), "{name}: {dts}");
            assert!(fs.file_exists("/dist/claimed.d.ts"), "{name}");
        }
    }
}

// contentmapper_test.go:300
#[test]
fn test_content_mapper_overlapping_extension_declaration_round_trip() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
        [
            ("/project/special/widget.part.toml", "export const special = 1;"),
            ("/project/other/widget.part.toml", "export const other = 2;"),
        ],
        true,
    ));
    let mappers = || {
        vec![
            include_mapper(
                "compound",
                "compound",
                &[".part.toml"],
                Some(include(&["special"])),
                &[],
            ),
            include_mapper("fallback", "fallback", &[".toml"], None, &[]),
        ]
    };
    let program = include_program(
        db,
        &fs,
        CompilerOptions {
            no_lib: Tristate::True,
            declaration: Tristate::True,
            emit_declaration_only: Tristate::True,
            module: ModuleKind::PRESERVE,
            module_resolution: ModuleResolutionKind::BUNDLER,
            root_dir: "/project".to_string(),
            out_dir: "/dist".to_string(),
            ..Default::default()
        },
        &["/project/special/widget.part.toml", "/project/other/widget.part.toml"],
        "/project",
        mappers(),
        Some(verbatim_host()),
    );
    emit_to_fs(&program);
    assert!(fs.file_exists("/dist/special/widget.d.part.toml.ts"));
    assert!(fs.file_exists("/dist/other/widget.part.d.toml.ts"));

    fs.write_file(
        "/dist/main.ts",
        r#"
		import { special } from "./special/widget.part.toml";
		import { other } from "./other/widget.part.toml";
		export const values = { special, other };
	"#,
    )
    .unwrap();
    let consumer = include_program(
        db,
        &fs,
        CompilerOptions {
            no_lib: Tristate::True,
            allow_arbitrary_extensions: Tristate::True,
            module: ModuleKind::PRESERVE,
            module_resolution: ModuleResolutionKind::BUNDLER,
            ..Default::default()
        },
        &["/dist/main.ts"],
        "/dist",
        mappers(),
        Some(verbatim_host()),
    );
    let main = consumer.get_source_file("/dist/main.ts").unwrap();
    for (i, path) in ["/dist/special/widget.d.part.toml.ts", "/dist/other/widget.part.d.toml.ts"]
        .iter()
        .enumerate()
    {
        let resolved = consumer.get_resolved_module_from_module_specifier(main, main.imports()[i]);
        assert_eq!(resolved.unwrap().resolved_file_name, *path);
    }
    assert_eq!(consumer.get_semantic_diagnostics(&Context::default(), Some(main)).len(), 0);
}

// contentmapper_test.go:346
#[test]
fn test_content_mapper_excluded_resolution() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let native: Option<Vec<String>> = Some(vec![".native".to_string(), String::new()]);
    for (name, target, include_specs, root_dirs, suffixes, mapped) in [
        (
            "excluded file allows declaration fallback",
            "/project/src/blob.d.vue.ts",
            &["elsewhere"][..],
            None,
            None,
            false,
        ),
        ("empty include", "/project/src/blob.d.vue.ts", &[][..], None, None, false),
        (
            "excluded suffix allows included file",
            "/project/src/blob.vue",
            &["**/blob.vue"][..],
            None,
            native,
            true,
        ),
        (
            "excluded root allows included root",
            "/project/generated/blob.vue",
            &["generated"][..],
            Some(vec!["/project/src".to_string(), "/project/generated".to_string()]),
            None,
            true,
        ),
    ] {
        let mut files = vec![
            ("/project/src/main.ts", r#"import "./blob.vue";"#),
            ("/project/src/blob.vue", "<template />"),
            ("/project/src/blob.native.vue", "<template />"),
            ("/project/src/blob.d.vue.ts", "export {};"),
            ("/project/generated/blob.vue", "<template />"),
        ];
        if root_dirs.is_some() {
            files.retain(|(path, _)| *path != "/project/src/blob.d.vue.ts");
        }
        let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files, true));
        let program = include_program(
            db,
            &fs,
            CompilerOptions {
                no_lib: Tristate::True,
                module: ModuleKind::PRESERVE,
                module_resolution: ModuleResolutionKind::BUNDLER,
                root_dirs,
                module_suffixes: suffixes,
                out_dir: "/dist".to_string(),
                allow_arbitrary_extensions: Tristate::True,
                ..Default::default()
            },
            &["/project/src/main.ts"],
            "/project",
            vec![include_mapper("mapper", "", &[".vue"], Some(include(include_specs)), &[])],
            Some(fake_host(move |_db, file_name, _| {
                assert!(mapped, "{name}: unexpected transform of {file_name}");
                assert_eq!(file_name, target, "{name}");
                Ok(result("export {};", ".ts", tsrs_spanmap::new(&[])))
            })),
        );
        let main = program.get_source_file("/project/src/main.ts").unwrap();
        let resolved = program.get_resolved_module_from_module_specifier(main, main.imports()[0]);
        let resolved = resolved.expect(name);
        assert_eq!(resolved.resolved_file_name, target, "{name}");
        assert_eq!(resolved.resolved_using_extra_extensions, mapped, "{name}");
        let diags = program.get_include_processor_diagnostics(main);
        assert_eq!(diags.len(), 0, "{name}: {diags:?}");
        assert!(program.get_source_file(resolved.resolved_file_name).is_some(), "{name}");
        assert_eq!(program.get_syntactic_diagnostics(&Context::default(), None).len(), 0, "{name}");
        emit_to_fs(&program);
        assert!(!fs.file_exists("/dist/blob.js"), "{name}");
    }
}

// contentmapper_test.go:405
#[test]
fn test_content_mapper_literal_rewrite_validation() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let src_generated = || Some(vec!["/project/src".to_string(), "/project/generated".to_string()]);
    let native = || Some(vec![".native".to_string(), String::new()]);
    for (name, target, output, include_specs, root_dirs, module_suffixes, conflict, rewrite) in [
        (
            "rootDirs/conflict",
            "/project/generated/blob.toml",
            ".js",
            &["generated"][..],
            src_generated(),
            None,
            true,
            false,
        ),
        (
            "both/conflict",
            "/project/generated/blob.native.toml",
            ".js",
            &["generated"][..],
            src_generated(),
            native(),
            true,
            false,
        ),
        (
            "rootDirs/matching",
            "/project/generated/blob.toml",
            ".js",
            &["src", "generated"][..],
            src_generated(),
            None,
            false,
            true,
        ),
        (
            "rootDirs/identity",
            "/project/generated/blob.toml",
            ".toml",
            &["generated"][..],
            src_generated(),
            None,
            false,
            false,
        ),
        (
            "moduleSuffixes/conflict",
            "/project/src/blob.native.toml",
            ".js",
            &["**/*.native.toml"][..],
            None,
            native(),
            true,
            false,
        ),
        (
            "moduleSuffixes/matching",
            "/project/src/blob.native.toml",
            ".js",
            &["**/*.toml"][..],
            None,
            native(),
            false,
            true,
        ),
        (
            "moduleSuffixes/identity",
            "/project/src/blob.native.toml",
            ".toml",
            &["**/*.native.toml"][..],
            None,
            native(),
            false,
            false,
        ),
    ] {
        for module_kind in [ModuleKind::PRESERVE, ModuleKind::ES_NEXT, ModuleKind::COMMON_JS] {
            for declaration in [Tristate::False, Tristate::True] {
                let mut case = format!("{name}/{module_kind:?}");
                if declaration.is_true() {
                    case += "/declaration";
                }
                let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
                    [
                        (
                            "/project/src/main.ts",
                            r#"
						import { make } from "./blob.toml";
						import type { TypeOnly } from "./blob.toml";
						export { value } from "./blob.toml";
						export type { TypeOnly as ExportedType } from "./blob.toml";
						export const box = make();
						export type BoxType = import("./blob.toml").Box;
						export type DirectType = TypeOnly;
					"#,
                        ),
                        (
                            target,
                            "export const value = 1; export class Box {} export interface TypeOnly {} export function make() { return new Box(); }",
                        ),
                    ],
                    true,
                ));
                let program = include_program(
                    db,
                    &fs,
                    CompilerOptions {
                        no_lib: Tristate::True,
                        declaration,
                        rewrite_relative_import_extensions: Tristate::True,
                        module: module_kind,
                        module_resolution: ModuleResolutionKind::BUNDLER,
                        out_dir: "/dist".to_string(),
                        root_dir: "/project".to_string(),
                        root_dirs: root_dirs.clone(),
                        module_suffixes: module_suffixes.clone(),
                        ..Default::default()
                    },
                    &["/project/src/main.ts"],
                    "/project",
                    vec![include_mapper(
                        "mapper",
                        "mapper",
                        &[".toml"],
                        Some(include(include_specs)),
                        &[(".toml", output)],
                    )],
                    Some(verbatim_host()),
                );
                let main = program.get_source_file("/project/src/main.ts").unwrap();
                let diags = program.get_semantic_diagnostics(&Context::default(), Some(main));
                if conflict {
                    let expected = if declaration.is_true() { 5 } else { 4 };
                    assert_eq!(diags.len(), expected, "{case}: {diags:?}");
                    let message = if root_dirs.is_some() {
                        if module_suffixes.is_some() {
                            &diagnostics::THIS_RELATIVE_IMPORT_PATH_IS_UNSAFE_TO_REWRITE_BECAUSE_IT_APPEARS_NOT_TO_MATCH_THE_CONTENT_MAPPER_S_INCLUDE_BUT_DOES_AFTER_RESOLUTION_WITH_ROOT_DIRS_AND_MODULE_SUFFIXES
                        } else {
                            &diagnostics::THIS_RELATIVE_IMPORT_PATH_IS_UNSAFE_TO_REWRITE_BECAUSE_IT_APPEARS_NOT_TO_MATCH_THE_CONTENT_MAPPER_S_INCLUDE_BUT_DOES_AFTER_RESOLUTION_WITH_ROOT_DIRS
                        }
                    } else {
                        &diagnostics::THIS_RELATIVE_IMPORT_PATH_IS_UNSAFE_TO_REWRITE_BECAUSE_IT_APPEARS_NOT_TO_MATCH_THE_CONTENT_MAPPER_S_INCLUDE_BUT_DOES_AFTER_RESOLUTION_WITH_MODULE_SUFFIXES
                    };
                    for diag in &diags {
                        assert_eq!(diag.code(), message.code(), "{case}");
                        assert_eq!(diag.message_args().len(), 0, "{case}");
                    }
                } else {
                    assert_eq!(diags.len(), 0, "{case}: {diags:?}");
                }
                emit_to_fs(&program);
                let specifier = if rewrite { r#""./blob.js""# } else { r#""./blob.toml""# };
                let mut outputs = vec!["/dist/src/main.js"];
                if declaration.is_true() {
                    outputs.push("/dist/src/main.d.ts");
                }
                for output in outputs {
                    let text = fs.read_file(output).expect(&case);
                    assert!(text.contains(specifier), "{case}: {text}");
                }
            }
        }
    }
}
