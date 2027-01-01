// program_test.go (the parts about program reuse and pluggable checker pools; tracing is not ported).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tsrs_core::P;
use tsrs_core::tspath::Path;
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, vfstest};

use tsrs_compiler::checkerpool::CheckerPoolImpl;
use tsrs_compiler::{
    CheckerHandle, CheckerPool, CompilerHost, Context, CreateCheckerPool, PooledChecker, Program,
    ProgramOptions, new_compiler_host, new_program,
};

struct ParseConfigHostImpl {
    fs: Arc<dyn FS>,
}

impl ParseConfigHost for ParseConfigHostImpl {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

pub fn host_for<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
) -> Arc<dyn CompilerHost<'db> + 'db> {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files.iter().map(|&(k, v)| (k, v)), true));
    new_compiler_host(db, "/", fs, "", None, None, None)
}

#[test]
fn later_relative_import_restarts_package_imports_at_lower_depth() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            vfstest::MapFile::from(
                r#"{"compilerOptions":{"noLib":true,"module":"commonjs"},"files":["b.ts","a.ts"]}"#,
            ),
        ),
        (
            "/src/a.ts",
            vfstest::MapFile::from("import { util } from './lib/index'; export const a = util;"),
        ),
        ("/src/b.ts", vfstest::MapFile::from("import { util } from 'lib'; export const b = util;")),
        ("/src/lib/package.json", vfstest::MapFile::from(r#"{"name":"lib","types":"index.ts"}"#)),
        ("/src/lib/index.ts", vfstest::MapFile::from("export { util } from './util';")),
        ("/src/lib/util.ts", vfstest::MapFile::from("export const util = 1;")),
        ("/src/node_modules/lib/package.json", vfstest::symlink("/src/lib/package.json")),
        ("/src/node_modules/lib/index.ts", vfstest::symlink("/src/lib/index.ts")),
        ("/src/node_modules/lib/util.ts", vfstest::symlink("/src/lib/util.ts")),
    ];
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files, true));
    let config_host = &ParseConfigHostImpl { fs: Arc::clone(&fs) };
    let (config, diagnostics) = tsoptions::get_parsed_command_line_of_config_file(
        db,
        "/src/tsconfig.json",
        None,
        None,
        config_host,
        None,
    );
    assert_eq!(diagnostics, [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]);
    let program = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(
            db.store_config(config.unwrap()),
            new_compiler_host(db, "/", fs, "", None, None, None),
        ),
    )
    .unwrap();
    let util = program.get_source_file("/src/lib/util.ts").expect("transitive util import");
    assert!(!program.is_source_file_from_external_library(util));
    assert!(program.source_file_may_be_emitted(util, false));
}

// program_test.go: TestImportSourceProgram
#[test]
fn source_phase_imports_do_not_resolve_or_keep_stale_programs() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (source, evaluation) in [
        ("import source a from \"./a.js\";", "import { a as value } from \"./a.js\";"),
        ("import.source(\"./a.js\");", "import(\"./a.js\");"),
    ] {
        let config_file =
            r#"{"compilerOptions":{"module":"esnext","noLib":true},"files":["index.ts"]}"#;
        let content =
            format!("{source} import source b from \"missing\"; import.source(\"other\");");
        let files = [
            ("/src/tsconfig.json", config_file),
            ("/src/index.ts", content.as_str()),
            ("/src/a.ts", "export const a = 1;"),
        ];
        let config = config_for(db, &files);
        let program = new_program(
            db,
            &tsrs_compiler::Context::default(),
            ProgramOptions::new(config, host_for(db, &files)),
        )
        .unwrap();
        assert!(program.get_source_file("/src/a.ts").is_none());
        let file = program.get_source_file("/src/index.ts").unwrap();
        assert!(
            program
                .get_resolved_modules()
                .get(file.path())
                .is_none_or(tsrs_module::ModeAwareCache::is_empty)
        );
        assert!(program.get_unresolved_imports().is_empty());
        assert!(program.unresolved_package_names().is_empty());

        let edited = format!("{evaluation}{}", content.strip_prefix(source).unwrap());
        let edited_files = [files[0], ("/src/index.ts", edited.as_str()), files[2]];
        let (updated, _, reused) = program.update_program(
            &Context::default(),
            &Path::from("/src/index.ts"),
            host_for(db, &edited_files),
            None,
            None,
        );
        let updated = updated.unwrap();
        assert!(!reused);
        assert!(updated.get_source_file("/src/a.ts").is_some());
        let updated_file = updated.get_source_file("/src/index.ts").unwrap();
        for &specifier in updated_file.imports() {
            let resolved =
                updated.get_resolved_module_from_module_specifier(updated_file, specifier);
            assert_eq!(
                resolved.is_some_and(|module| module.is_resolved()),
                !specifier.parent().is_some_and(tsrs_ast::is_source_phase_import)
            );
        }

        let (restored, _, reused) = updated.update_program(
            &Context::default(),
            &Path::from("/src/index.ts"),
            host_for(db, &files),
            None,
            None,
        );
        let restored = restored.unwrap();
        assert!(!reused);
        assert!(restored.get_source_file("/src/a.ts").is_none());
    }
}

pub fn config_for<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
) -> P<'db, tsoptions::ParsedCommandLine<'db>> {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files.iter().map(|&(k, v)| (k, v)), true));
    let host = &ParseConfigHostImpl { fs };
    let (config, diagnostics) = tsoptions::get_parsed_command_line_of_config_file(
        db,
        "/src/tsconfig.json",
        None,
        None,
        host,
        None,
    );
    assert_eq!(diagnostics, [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]);
    db.store_config(config.unwrap())
}

#[test]
fn program_emit_returns_the_maps_written_for_javascript_and_declarations() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"target":"esnext","sourceMap":true,"declaration":true,"declarationMap":true},"files":["a.ts"]}"#,
        ),
        ("/src/a.ts", "export const word = \"📚\";"),
    ];
    let emit = |collect| {
        let host = host_for(db, &files);
        let program = new_program(
            db,
            &tsrs_compiler::Context::default(),
            ProgramOptions::new(config_for(db, &files), Arc::clone(&host)),
        )
        .unwrap();
        let ctx = Context::default();
        let options = tsrs_compiler::EmitOptions::default();
        let result = if collect {
            program.emit(&ctx, &options).unwrap()
        } else {
            program.emit_with_map_data(&ctx, &options, false).unwrap()
        };
        let outputs =
            ["/src/a.js.map", "/src/a.d.ts.map"].map(|path| host.fs().read_file(path).unwrap());
        for map in &result.source_maps {
            let written = host.fs().read_file(&format!("{}.map", map.generated_file)).unwrap();
            let json = tsrs_core::json::unmarshal(&written).unwrap();
            assert_eq!(map.source_map, tsrs_sourcemap::RawSourceMap::from_json(&json).unwrap());
        }
        (outputs, result.source_maps.len())
    };
    let (api_output, api_maps) = emit(true);
    let (file_output, file_maps) = emit(false);
    assert_eq!(api_maps, 2);
    assert_eq!(file_maps, 0);
    assert_eq!(api_output, file_output);
}

// A one-shot builder releases a finished project while other projects
// still use the same ProgramStorage. Only file data can stay behind.
#[test]
fn build_releases_checker_records_after_declaration_emit() {
    if tsrs_core::sharedgraph::COMPILED_IN {
        return;
    }
    let config = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":[],"declaration":true},"files":["b.ts"]}"#,
        ),
        ("/src/b.ts", "export const b: string = 2;"),
    ];
    let ctx = Context::default();
    let mut opts = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
    opts.checker_regions = true;
    opts.single_threaded = tsrs_core::Tristate::True;
    let program = new_program(db, &ctx, opts).unwrap();
    let file = program.get_source_file("/src/b.ts").unwrap();
    let before = db.checker.local_records().used_bytes();
    let (owner, marker) = program.with_type_checker(&ctx, Some(file), |c| {
        let marker = Arc::new(());
        let weak = Arc::downgrade(&marker);
        let _ = c.db.local_records().alloc_owned(marker);
        (c.owner_id(), weak)
    });
    let diagnostics = program.get_semantic_diagnostics_for_incremental(&ctx, &[file]);
    assert_eq!(diagnostics[&file].len(), 1);
    assert_eq!(program.get_declaration_diagnostics(&ctx, None), []);
    let output = Mutex::new(Vec::new());
    let result = program
        .emit(
            &ctx,
            &tsrs_compiler::EmitOptions {
                write_file: Some(&|_, text, _| {
                    output.lock().unwrap().push(text.to_owned());
                    Ok(())
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!result.emit_skipped);
    assert_eq!(result.diagnostics, []);
    assert_eq!(program.with_type_checker(&ctx, Some(file), |c| c.owner_id()), owner);
    assert!(marker.upgrade().is_some());
    drop(program);
    assert!(marker.upgrade().is_none());
    assert_eq!(db.checker.local_records().used_bytes(), before);
    assert_eq!(diagnostics[&file][0].code(), 2322);
    assert_eq!(diagnostics[&file][0].file().unwrap().text(), files[1].1);
    let mut output = output.into_inner().unwrap();
    output.sort();
    assert_eq!(output, ["export const b = 2;\n", "export declare const b: string;\n"]);
}

// Watch can ask for globals after checking only one module. A later
// query on an idle slot must run, count its checker and keep its owner.
#[test]
fn watch_activates_reference_checkers_as_files_are_visited() {
    if tsrs_core::sharedgraph::COMPILED_IN
        || tsrs_core::ptr::shared_check::enabled()
        || !super::isolated::in_child(
            "program_test::watch_activates_reference_checkers_as_files_are_visited",
            &[("TSRS_LAZY_DTS", "1"), ("TSRS_CHECKER_ASSIGNMENT", "go")],
        )
    {
        return;
    }

    let config = tsrs_compiler::ConfigStorage::new();
    let mut storage = tsrs_compiler::ProgramStorage::new(&config);
    storage.watch_libraries = tsrs_compiler::WatchLibraries::enabled();
    let db = &storage;
    let ctx = Context::default();
    for no_emit in [true, false] {
        let json = format!(
            r#"{{"compilerOptions":{{"noLib":true,"types":[],"noEmit":{no_emit},"checkers":2}},"files":["a.ts","b.ts"]}}"#
        );
        let files = [
            ("/src/tsconfig.json", json.as_str()),
            ("/src/a.ts", "export const a: string = 1;"),
            ("/src/b.ts", "export const b: string = 2;"),
        ];
        let mut opts = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
        opts.checker_regions = true;
        opts.single_threaded = tsrs_core::Tristate::False;
        let program = new_program(db, &ctx, opts).unwrap();
        let a = program.get_source_file("/src/a.ts").unwrap();
        let b = program.get_source_file("/src/b.ts").unwrap();
        let records = db.checker.local_records();
        let before = records.used_bytes();
        let run = |file| {
            assert!(program.for_each_checker_query(&ctx, &[file], |checker, _, f| {
                assert_eq!(f, file);
                let diagnostics = checker.get_diagnostics_exported(&ctx, f);
                assert_eq!(diagnostics.len(), 1);
                assert_eq!(diagnostics[0].code(), 2322);
                assert_eq!(diagnostics[0].file(), Some(f));
            }));
        };
        run(b);
        let check_globals = || {
            let globals = program.get_global_diagnostics(&ctx);
            assert_eq!(globals.len(), 10);
            assert!(globals.iter().all(|d| d.code() == 2318));
            globals.len()
        };
        let missing = check_globals();
        let (first, types) =
            program.with_type_checker(&ctx, Some(b), |c| (c.owner_id(), c.type_count));
        assert_eq!(program.type_count(), types as usize);

        // Incremental builds request an isolated declaration signature even
        // under noEmit. The same checker must then supply diagnostics.
        let output = Mutex::new(Vec::new());
        let write = |_: &str, text: &str, _: &mut tsrs_compiler::WriteFileData| {
            output.lock().unwrap().push(text.to_owned());
            Ok(())
        };
        let emit = |emit_only| {
            let result = program
                .emit(
                    &ctx,
                    &tsrs_compiler::EmitOptions {
                        target_source_files: Some(vec![b]),
                        emit_only,
                        write_file: Some(&write),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert!(!result.emit_skipped);
            assert_eq!(result.diagnostics, []);
            std::mem::take(&mut *output.lock().unwrap())
        };
        assert_eq!(
            emit(tsrs_compiler::EmitOnly::EmitOnlyBuilderSignature),
            ["export declare const b: string;\n"]
        );
        assert_eq!(program.with_type_checker(&ctx, Some(b), |c| c.owner_id()), first);
        let other = program.with_type_checker(&ctx, Some(a), |c| c.owner_id());
        assert_ne!(first, other);
        assert!(program.type_count() > types as usize);
        run(a);
        assert_eq!(check_globals(), missing);
        assert_eq!(program.with_type_checker(&ctx, Some(a), |c| c.owner_id()), other);
        assert_eq!(program.with_type_checker(&ctx, Some(b), |c| c.owner_id()), first);
        let reports = program.get_semantic_diagnostics_for_incremental(&ctx, &[a, b]);
        for f in [a, b] {
            assert_eq!(reports[&f].len(), 1);
            assert_eq!(reports[&f][0].file(), Some(f));
            assert_eq!(reports[&f][0].code(), 2322);
        }
        assert_eq!(check_globals(), missing);
        if !no_emit {
            assert_eq!(emit(tsrs_compiler::EmitOnly::EmitOnlyJs), ["export const b = 2;\n"]);
            assert_eq!(program.with_type_checker(&ctx, Some(b), |c| c.owner_id()), first);
        }
        assert_eq!(records.used_bytes(), before);
    }
}

#[test]
fn parallel_checkers_join_borrowed_work_on_panic() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true,"types":[],"checkers":2}}"#),
        ("/src/a.ts", "export const a = 1;"),
        ("/src/b.ts", "export const b = 2;"),
    ];
    let make_program = || {
        let mut opts = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
        opts.single_threaded = tsrs_core::Tristate::False;
        new_program(db, &Context::default(), opts).unwrap()
    };
    let program = make_program();
    let completed = AtomicUsize::new(0);
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        program.for_each_checker_parallel(|index, _| {
            assert_ne!(index, 0, "aborted checker");
            completed.fetch_add(1, Ordering::Relaxed);
        });
    }));
    assert!(failure.is_err());
    assert_eq!(completed.load(Ordering::Relaxed), 1);

    // A failed callback poisons its checker. A new program on the same
    // driver must still be able to run a complete group and reuse it.
    let next = make_program();
    for _ in 0..2 {
        let seen = AtomicUsize::new(0);
        next.for_each_checker_parallel(|index, _| {
            seen.fetch_or(1 << index, Ordering::Relaxed);
        });
        assert_eq!(seen.load(Ordering::Relaxed), 3);
    }
}

#[test]
fn program_owners_and_detached_checker_data_have_distinct_lifetimes() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", "export const a = 1;"),
    ];
    let host = host_for(db, &files);
    let weak_host = Arc::downgrade(&host);
    let ctx = Context::default();
    let region = tsrs_core::arena::Region::new(64 << 10);
    let weak_region = region.weak();
    let config = config_for(db, &files);
    let program = {
        let _scope = region.enter();
        let mut options = ProgramOptions::new(config, host);
        // Parallel loading drops the resolver and its host on a helper thread.
        // Here the final host release must be observable synchronously.
        options.single_threaded = tsrs_core::Tristate::True;
        options.checker_regions = true;
        new_program(db, &ctx, options).unwrap()
    };
    drop(region);
    assert!(weak_region.upgrade().is_some());
    let weak_program = Arc::downgrade(&program);
    let retained = program.to_arc();
    let checker_id = program.get_type_checker(&ctx).owner_id();
    drop(program);
    assert_eq!(retained.get_type_checker(&ctx).owner_id(), checker_id);

    let checker_host = retained.checker_host();
    drop(retained);
    assert!(weak_program.upgrade().is_none(), "the pool must not retain its owner");
    assert!(weak_region.upgrade().is_some());
    let file = checker_host.get_source_file("/src/a.ts").unwrap();
    assert_eq!(file.text(), files[1].1);
    assert!(checker_host.diagnostics_slot(file).is_none());
    assert!(weak_host.upgrade().is_some());
    drop(checker_host);
    assert!(weak_host.upgrade().is_none());
    assert!(weak_region.upgrade().is_none());
}

#[test]
fn program_options_retain_the_command_line_before_loading() {
    let options_owner = {
        let config_storage = tsrs_compiler::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

        let files = [
            (
                "/src/tsconfig.json",
                r#"{"compilerOptions":{"noLib":true,"paths":{"alias":["./a.ts"]}},"files":["a.ts"]}"#,
            ),
            ("/src/a.ts", "export const a = 1;"),
        ];
        let region = tsrs_core::arena::Region::new_scratch(64 << 10);
        let region_owner = region.weak();
        let (mut options, weak) = {
            let _scope = region.enter();
            let config = config_for(db, &files);
            let weak = Arc::downgrade(config.compiler_options().unwrap().paths.as_ref().unwrap());
            (ProgramOptions::new(config, host_for(db, &files)), weak)
        };
        drop(region);
        assert!(region_owner.upgrade().is_none());
        assert!(weak.upgrade().is_some());
        options.single_threaded = tsrs_core::Tristate::True;
        let program = new_program(db, &Context::default(), options).unwrap();
        let checker_host = program.checker_host();
        drop(program);
        assert!(weak.upgrade().is_some());
        assert_eq!(checker_host.get_source_file("/src/a.ts").unwrap().text(), files[1].1);
        drop(checker_host);
        weak
    };
    assert!(options_owner.upgrade().is_none());
}

#[test]
fn reused_program_retains_only_current_file_versions() {
    fn run<'db>(db: tsrs_compiler::ProgramDb<'db>) {
        use tsrs_core::arena::Region;

        for registered in [false, true] {
            let mut files = [
                (
                    "/src/tsconfig.json",
                    r#"{"compilerOptions":{"noLib":true},"files":["a.ts","b.ts"]}"#,
                ),
                ("/src/a.ts", "export const a = 1;"),
                ("/src/b.ts", "export const b = 1;"),
            ];
            let mut options = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
            options.single_threaded = tsrs_core::Tristate::True;
            let external = Region::new_scratch(64 << 10);
            let external_owner = external.weak();
            options.retain_region(external);
            let first = new_program(db, &Context::default(), options).unwrap();
            let mut edit = |old: &Program<'db>, index: usize, text: &'static str| {
                files[index].1 = text;
                let region =
                    if registered { Region::new(64 << 10) } else { Region::new_scratch(64 << 10) };
                let _scope = region.enter();
                let (next, file, reused) = old.reuse_program(
                    &Path::from(files[index].0),
                    host_for(db, &files),
                    None,
                    None,
                );
                assert!(reused);
                assert!(db.local().contains(file.unwrap().addr()));
                (next.unwrap(), region.weak())
            };
            let (second, a) = edit(&first, 1, "export const a = 2;");
            drop(first);
            let (third, b) = edit(&second, 2, "export const b = 2;");
            let previous = Arc::downgrade(&second);
            drop(second);
            assert!(previous.upgrade().is_none());
            assert!(
                a.upgrade().is_none(),
                "the file belongs to the graph, independent of the edit scope"
            );
            let old_id =
                tsrs_ast::get_node_id(third.get_source_file("/src/a.ts").unwrap().as_node());
            let old = third.source_file_by_node_id(old_id).unwrap();
            assert_eq!(old.text(), "export const a = 2;");
            let (last, c) = edit(&third, 1, "export const a = 3;");
            let new_id =
                tsrs_ast::get_node_id(last.get_source_file("/src/a.ts").unwrap().as_node());
            let new = last.source_file_by_node_id(new_id).unwrap();
            assert_eq!(old.index_in(&third), new.index_in(&last));
            assert!(old.index_in(&last).is_none());
            assert!(new.index_in(&third).is_none());
            assert!(third.source_file_by_node_id(new_id).is_none());
            drop(third);
            assert!(last.source_file_by_node_id(old_id).is_none());
            assert_eq!(new.text(), "export const a = 3;");
            assert!(b.upgrade().is_none());
            let checker_host = last.checker_host();
            drop(last);
            assert!(c.upgrade().is_none());
            assert!(external_owner.upgrade().is_some());
            assert_eq!(
                checker_host.get_source_file("/src/b.ts").unwrap().text(),
                "export const b = 2;"
            );
            drop(checker_host);
            assert!(external_owner.upgrade().is_none());
        }
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config_storage));
}

#[test]
fn reused_program_keeps_loader_alive_until_last_version_drops() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", "export const a = 1;"),
    ];
    let host = host_for(db, &files);
    let original_host = Arc::downgrade(&host);
    let mut options = ProgramOptions::new(config_for(db, &files), host);
    options.single_threaded = tsrs_core::Tristate::True;
    let first = new_program(db, &Context::default(), options).unwrap();
    let edited = [files[0], ("/src/a.ts", "export const a = 2;")];
    let (next, _, reused) =
        first.reuse_program(&Path::from("/src/a.ts"), host_for(db, &edited), None, None);
    assert!(reused);
    let next = next.unwrap();
    drop(first);
    assert!(original_host.upgrade().is_some());
    assert_eq!(next.get_source_file("/src/a.ts").unwrap().text(), edited[1].1);
    drop(next);
    assert!(original_host.upgrade().is_none());
}

#[test]
fn reused_program_shares_and_releases_symlink_indexes() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", "export const a = 1;"),
    ];
    let mut options = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
    options.single_threaded = tsrs_core::Tristate::True;
    let first = new_program(db, &Context::default(), options).unwrap();
    let cache = first.get_symlink_cache();
    let link = Path::from("/src/node_modules/pkg/");
    let real = Path::from("/src/packages/pkg/");
    let file = Path::from("/src/packages/pkg/a.ts");
    cache.process_resolution("/src/node_modules/pkg/a.ts", file.as_str());
    let directory = Arc::downgrade(&cache.directories().load(&link).unwrap().unwrap());
    let directories = Arc::downgrade(&cache.directories_by_realpath().load(&real).unwrap());
    let files_by_path = Arc::downgrade(&cache.files_by_realpath().load(&file).unwrap());
    let edited = [files[0], ("/src/a.ts", "export const a = 2;")];
    let (next, _, reused) =
        first.reuse_program(&Path::from("/src/a.ts"), host_for(db, &edited), None, None);
    assert!(reused);
    let next = next.unwrap();
    assert!(std::ptr::eq(cache, next.get_symlink_cache()));
    drop(first);
    assert_eq!(directory.upgrade().unwrap().real_path, real);
    assert_eq!(directories.upgrade().unwrap().size(), 1);
    assert!(files_by_path.upgrade().unwrap().has(&"/src/node_modules/pkg/a.ts".to_string()));
    drop(next);
    assert!(directory.upgrade().is_none());
    assert!(directories.upgrade().is_none());
    assert!(files_by_path.upgrade().is_none());
}

// A pool outside the built-in one: hands out checkers through `CheckerHandle::external` and takes them back on
// release, like the project system's pool.
struct TestPool<'db> {
    db: tsrs_compiler::ProgramDb<'db>,
    program: Arc<dyn tsrs_checker::Program<'db> + 'db>,
    idle: Arc<Mutex<Vec<PooledChecker<'db, 'db>>>>,
    acquired: Arc<AtomicUsize>,
}

impl<'db> CheckerPool<'db> for TestPool<'db> {
    fn get_checker(
        &self,
        _ctx: &Context,
        _file: Option<P<'db, tsrs_ast::SourceFile<'db>>>,
    ) -> CheckerHandle<'db, '_> {
        self.acquired.fetch_add(1, Ordering::Relaxed);
        let checker = self.idle.lock().unwrap().pop().unwrap_or_else(|| {
            PooledChecker::new(tsrs_checker::new_checker(
                &self.db.checker,
                Arc::clone(&self.program),
            ))
        });
        CheckerHandle::external(checker, |checker| self.idle.lock().unwrap().push(checker))
    }
}

#[test]
fn external_checker_returns_once_on_unwind() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", "export const a = 1"),
    ];
    let ctx = Context::default();
    let program =
        new_program(db, &ctx, ProgramOptions::new(config_for(db, &files), host_for(db, &files)))
            .unwrap();
    let pool = TestPool {
        db,
        program: program.checker_host(),
        idle: Arc::default(),
        acquired: Arc::default(),
    };
    let id = pool.get_checker(&ctx, None).owner_id();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _checker = pool.get_checker(&ctx, None);
        panic!("client aborted");
    }));
    assert!(result.is_err());
    assert_eq!(pool.acquired.load(Ordering::Relaxed), 2);
    assert_eq!(pool.idle.lock().unwrap().len(), 1);
    let checker = pool.get_checker(&ctx, None);
    assert_eq!(checker.owner_id(), id);
    assert!(pool.idle.lock().unwrap().is_empty());
}

// Declaration diagnostics exported by an anonymous class can outlive the
// semantic checker. Reading the cache must leave a retired worker idle.
#[test]
fn declaration_diagnostic_survives_its_private_checker() {
    if tsrs_core::sharedgraph::COMPILED_IN {
        return;
    }
    let config = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":[],"noEmit":true},"files":["b.ts","c.ts"]}"#,
        ),
        ("/src/b.ts", "export const b = class { private x = 1 }"),
        ("/src/c.ts", "export const c = class { private x = 1 }"),
    ];
    let ctx = Context::default();
    let mut opts = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
    opts.checker_regions = true;
    opts.single_threaded = tsrs_core::Tristate::True;
    let program = new_program(db, &ctx, opts).unwrap();
    let b = program.get_source_file("/src/b.ts").unwrap();
    let records = db.checker.local_records();
    let before = records.used_bytes();

    let original = program.with_type_checker(&ctx, Some(b), |c| c.owner_id());
    let diagnostics = program.get_declaration_diagnostics(&ctx, Some(b));
    assert_eq!(program.with_type_checker(&ctx, Some(b), |c| c.owner_id()), original);
    let c = program.get_source_file("/src/c.ts").unwrap();
    let _ = program.get_semantic_diagnostics_for_incremental(&ctx, &[b, c]);

    // A cache miss on a retired slot uses a temporary checker. The
    // diagnostic can be read again without acquiring another checker.
    let late = program.get_declaration_diagnostics(&ctx, Some(c));
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].file(), Some(c));
    assert_eq!(late[0].code(), 4094);
    let total = program.type_count();
    let (cancelled, cancel) = ctx.with_cancel();
    cancel.call();
    let cached = program.get_declaration_diagnostics(&cancelled, Some(b));
    assert_eq!(program.get_declaration_diagnostics(&cancelled, Some(c)), late);
    assert_eq!(cached, diagnostics);
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].file(), Some(b));
    assert_eq!(cached[0].pos(), Some(13));
    assert_eq!(cached[0].code(), 4094);
    assert_eq!(program.type_count(), total);
    assert_eq!(records.used_bytes(), before);
    drop(program);
    assert_eq!(diagnostics[0].code(), 4094);
    assert_eq!(diagnostics[0].file().unwrap().text(), files[1].1);
    assert_eq!(late[0].file().unwrap().text(), files[2].1);
}

#[test]
fn builtin_pool_owns_its_checker_regions() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", "export const a = 1"),
    ];
    let ctx = Context::default();
    let mut options = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
    options.checker_regions = true;
    let program = new_program(db, &ctx, options).unwrap();
    let pool = CheckerPoolImpl::new(&program, None);
    let checker = pool.get_checker(&ctx, None);
    // Scratch regions are unregistered. Observe destruction through a value owned by the region.
    let probe = Arc::new(());
    let region = tsrs_core::arena::current_region().unwrap();
    assert_eq!(region.allocated_bytes(), 0);
    let _ = region.allocator().alloc(Arc::clone(&probe));
    drop(region);
    let id = checker.owner_id();
    drop(checker);
    assert_eq!(pool.get_checker(&ctx, None).owner_id(), id);
    assert_eq!(Arc::strong_count(&probe), 2);
    drop(pool);
    assert_eq!(Arc::strong_count(&probe), 1);
}

// program_test.go:95 TestProgramHostsAndFactories
#[test]
fn program_hosts_and_factories() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let index = "/// <reference types=\"dep\" />\nimport { value } from \"./dep.js\"; export const result = value;";
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"module":"nodenext"},"files":["index.ts"]}"#,
        ),
        ("/src/index.ts", index),
        ("/src/dep.ts", "export const value = 1;"),
        ("/src/node_modules/@types/dep/index.d.ts", "export {};"),
    ];
    let config = config_for(db, &files);
    let pools = Arc::new(AtomicUsize::new(0));
    let resolvers = Arc::new(AtomicUsize::new(0));
    let mut opts = ProgramOptions::new(config, host_for(db, &files));
    let pools_c = std::sync::Arc::clone(&pools);
    opts.create_checker_pool = Some(Arc::new(move |p| {
        pools_c.fetch_add(1, Ordering::Relaxed);
        Box::new(CheckerPoolImpl::new(p, None))
    }));
    let resolvers_c = std::sync::Arc::clone(&resolvers);
    opts.create_module_resolver = Some(Arc::new(move |options| {
        resolvers_c.fetch_add(1, Ordering::Relaxed);
        Box::new(tsrs_module::new_resolver(db, options))
    }));
    let p = new_program(db, &tsrs_compiler::Context::default(), opts).unwrap();
    assert_eq!(pools.load(Ordering::Relaxed), 1);
    assert_eq!(resolvers.load(Ordering::Relaxed), 1);
    let old_file = p.get_source_file("/src/index.ts").unwrap();
    let resolved =
        p.get_resolved_module_from_module_specifier(old_file, old_file.imports()[0]).unwrap();
    assert!(resolved.is_resolved());
    let resolved_type_ref = p
        .get_resolved_type_reference_directive_from_type_reference_directive(
            old_file.type_reference_directives()[0],
            old_file,
        )
        .unwrap();
    assert!(resolved_type_ref.is_resolved());

    let new_index = format!("\n{index}");
    let new_files = [
        files[0],
        ("/src/index.ts", new_index.as_str()),
        files[2],
        files[3],
        ("/probe/package.json", r#"{"name":"new-host"}"#),
    ];
    let new_host = host_for(db, &new_files);
    let pools_c = std::sync::Arc::clone(&pools);
    let new_host_c = std::sync::Arc::clone(&new_host);
    let create: CreateCheckerPool = Arc::new(move |p| {
        pools_c.fetch_add(1, Ordering::Relaxed);
        assert!(Arc::ptr_eq(p.host(), &new_host_c));
        assert_eq!(p.get_source_file("/src/index.ts").unwrap().text(), format!("\n{index}"));
        Box::new(CheckerPoolImpl::new(p, None))
    });
    let (cloned, changed, reused) = p.reuse_program(
        &Path::from("/src/index.ts"),
        std::sync::Arc::clone(&new_host),
        Some(create),
        Some(Arc::new(|_| {
            panic!("cloning must reuse resolution data without invoking construction callbacks")
        })),
    );
    assert!(reused);
    let cloned = cloned.unwrap();
    let changed = changed.unwrap();
    assert_eq!(Some(changed), cloned.get_source_file("/src/index.ts"));
    assert_eq!(Some(old_file), p.get_source_file("/src/index.ts"));
    assert_eq!(
        cloned.get_resolved_module_from_module_specifier(changed, changed.imports()[0]),
        Some(resolved)
    );
    assert_eq!(
        cloned.get_resolved_type_reference_directive_from_type_reference_directive(
            changed.type_reference_directives()[0],
            changed
        ),
        Some(resolved_type_ref)
    );
    assert!(!Arc::ptr_eq(&cloned.resolution_data, &p.resolution_data));
    assert!(cloned.get_package_json_info("/probe/package.json").is_some());
    assert!(
        p.get_package_json_info("/probe/package.json").is_none(),
        "new lazy lookups must not populate the old generation's cache"
    );
    assert_eq!(pools.load(Ordering::Relaxed), 2);
    assert_eq!(resolvers.load(Ordering::Relaxed), 1);

    let (defaults, _, reused) = cloned.reuse_program(
        &Path::from("/src/index.ts"),
        std::sync::Arc::clone(&new_host),
        None,
        None,
    );
    assert!(reused);
    assert!(defaults.unwrap().compiler_checker_pool().is_some());
    assert_eq!(pools.load(Ordering::Relaxed), 2);

    let rebuild_files = [
        files[0],
        ("/src/index.ts", "import \"./other.js\";"),
        files[2],
        files[3],
        ("/src/other.ts", "export {};"),
    ];
    let rebuild_host = host_for(db, &rebuild_files);
    let (rebuilt, _, reused) = p.update_program(
        &Context::default(),
        &Path::from("/src/index.ts"),
        std::sync::Arc::clone(&rebuild_host),
        None,
        None,
    );
    let rebuilt = rebuilt.unwrap();
    assert!(!reused);
    assert!(rebuilt.compiler_checker_pool().is_some());
    assert!(Arc::ptr_eq(rebuilt.host(), &rebuild_host));
    assert!(rebuilt.get_source_file("/src/other.ts").is_some());
    assert_eq!(pools.load(Ordering::Relaxed), 2);
    assert_eq!(resolvers.load(Ordering::Relaxed), 1);
}

// tsrs-only: the diagnostics entry points give the same results through an external pool (Go's per-file
// `GetChecker` path) as through the built-in grouped pool, and every acquired checker is released.
#[test]
fn external_checker_pool_diagnostics() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"strict":true},"files":["a.ts","b.ts"]}"#,
        ),
        ("/src/a.ts", "export const a: number = \"x\";\nexport function f(x) { return x; }"),
        (
            "/src/b.ts",
            "import { a } from \"./a\";\nconst b: string = a;\n// @ts-expect-error\nconst ok = 1;",
        ),
    ];
    let config = config_for(db, &files);
    let builtin = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config, host_for(db, &files)),
    )
    .unwrap();
    let idle = Arc::new(Mutex::new(Vec::new()));
    let acquired = Arc::new(AtomicUsize::new(0));
    let mut opts = ProgramOptions::new(config, host_for(db, &files));
    let (idle_c, acquired_c) = (std::sync::Arc::clone(&idle), std::sync::Arc::clone(&acquired));
    opts.create_checker_pool = Some(Arc::new(move |program| {
        Box::new(TestPool {
            db: program.db,
            program: program.checker_host(),
            idle: std::sync::Arc::clone(&idle_c),
            acquired: std::sync::Arc::clone(&acquired_c),
        })
    }));
    let external = new_program(db, &tsrs_compiler::Context::default(), opts).unwrap();
    assert!(external.compiler_checker_pool().is_none());

    let ctx = Context::default();
    let messages = |program: &Program| -> Vec<String> {
        program
            .get_semantic_diagnostics(&ctx, None)
            .iter()
            .chain(program.get_suggestion_diagnostics(&ctx, None).iter())
            .map(|d| {
                let pos = d.pos().map_or_else(|| "-".to_string(), |pos| pos.to_string());
                format!("{}:{pos}:{}", d.file().unwrap().file_name(), d.code())
            })
            .collect()
    };
    let expected = messages(&builtin);
    assert!(expected.len() >= 4, "{expected:?}");
    assert_eq!(messages(&external), expected);
    let file = external.get_source_file("/src/b.ts").unwrap();
    let single: Vec<i32> =
        external.get_semantic_diagnostics(&ctx, Some(file)).iter().map(|d| d.code()).collect();
    assert_eq!(single, vec![2322, 2578]);
    assert_eq!(
        external.get_global_diagnostics(&ctx),
        [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]
    );
    {
        let c = external.get_type_checker_for_file(&ctx, file);
        assert!(!c.was_canceled());
    }
    assert_eq!(acquired.load(Ordering::Relaxed), 6);
    assert!(!idle.lock().unwrap().is_empty());
}

// program.go: GetDiagnosticsOfAnyProgram still collects globals after an options error.
#[test]
fn no_emit_option_errors_preserve_globals_and_later_file_checks() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noEmit":true,"noLib":true,"lib":["es5"],"types":[],"checkers":2}}"#,
        ),
        ("/src/a.ts", "export const a = 1;"),
        ("/src/b.ts", "import { a } from './a'; export const b: string = a;"),
    ];
    let ctx = Context::default();
    let program =
        new_program(db, &ctx, ProgramOptions::new(config_for(db, &files), host_for(db, &files)))
            .unwrap();
    let diagnostics = tsrs_compiler::get_diagnostics_of_any_program(
        &ctx,
        &program,
        None,
        false,
        &mut |ctx, _| {
            program.bind_source_files_ctx(ctx);
            Vec::new()
        },
        &mut |_, _| panic!("options errors should skip semantic checking"),
    );
    let codes: Vec<_> = diagnostics.iter().map(|d| d.code()).collect();
    assert!(codes.contains(&5053), "{codes:?}");
    assert!(codes.contains(&2318), "{codes:?}");

    // The first file query must still be able to assign files to the existing checkers.
    let file = program.get_source_file("/src/b.ts").unwrap();
    let diagnostics =
        tsrs_compiler::worker_pool().install(|| program.get_semantic_diagnostics(&ctx, Some(file)));
    let codes: Vec<_> = diagnostics.iter().map(|d| d.code()).collect();
    assert_eq!(codes, [2322]);
    assert_eq!(program.pool().state().associations.len(), 2);
}

// tsrs-only (fileregions.rs): after a type-check pass that freed a leaf, asking for that one file's diagnostics would
// read its freed tree and bind diagnostics; it panics instead (`fileregions::assert_not_freed`). The CLI never asks.
#[test]
fn single_file_diagnostics_of_a_freed_leaf_panic() {
    // Leaf prediction changes the allocation policy for the whole process.
    const TEST: &str = "program_test::single_file_diagnostics_of_a_freed_leaf_panic";
    const CHILD: &str = "TSRS_ISOLATED_TEST";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    if std::env::var_os(CHILD).is_none_or(|name| name != TEST) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, TEST)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed;"), "{stdout}");
        return;
    }
    // The file is predicted (`.test.`) and loaded as a root file, so it gets a region; nothing imports it.
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"noEmit":true},"files":["a.test.ts","b.ts"]}"#,
        ),
        ("/src/a.test.ts", "export const a: number = 1;"),
        ("/src/b.ts", "export const b = 1;"),
    ];
    tsrs_compiler::fileregions::enable(
        tsrs_compiler::LeafSettings {
            mode: tsrs_compiler::LeafMode::Free,
            stats: false,
            every_file: false,
        },
        "/",
    );
    let ctx = Context::default();
    for own_registry in [false, true] {
        let mut opts = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
        opts.leaf_files = tsrs_compiler::LeafMode::Free;
        opts.regions = own_registry.then(Arc::default);
        let program = new_program(db, &ctx, opts).unwrap();
        let file = program.get_source_file("/src/a.test.ts").unwrap();
        let id = tsrs_ast::get_node_id(file.as_node());
        assert!(!file.is_check_leaf());
        assert!(program.source_file_by_node_id(id).is_none());

        // The second program disables leaf freeing, but the first can
        // still retire the unchanged tree they share.
        let edited = [files[0], files[1], ("/src/b.ts", "export const b = 2;")];
        let (next, changed, reused) =
            program.reuse_program(&Path::from("/src/b.ts"), host_for(db, &edited), None, None);
        assert!(reused);
        let next = next.unwrap();
        assert_eq!(next.get_source_file("/src/a.test.ts"), Some(file));
        assert!(next.source_file_by_node_id(id).is_none());
        let changed_id = tsrs_ast::get_node_id(changed.unwrap().as_node());
        assert_eq!(next.source_file_by_node_id(changed_id).unwrap().text(), edited[2].1);

        let _ = program.get_semantic_diagnostics(&ctx, None);
        assert!(file.is_check_leaf());
        assert!(program.source_file_by_node_id(id).is_none());
        assert!(next.source_file_by_node_id(id).is_none());
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            program.get_semantic_diagnostics(&ctx, Some(file))
        }))
        .unwrap_err();
        assert!(
            panic.downcast_ref::<String>().unwrap().contains("was freed after the type-check pass")
        );
    }
}

// tsrs-only: a program made by `reuse_program` takes over the file assignment of the pool of the program it reuses
// (checkerpool.rs `inherited_associations`) instead of computing its own, once that pool has assigned its files.
#[test]
fn a_reused_program_keeps_the_checker_assignment() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    // Assignment is process-wide; exercise both defaults without racing the other compiler tests.
    let Ok(assignment) = std::env::var("TSRS_CHECKER_ASSIGNMENT") else {
        for assignment in ["go", "locality"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "program_test::a_reused_program_keeps_the_checker_assignment"])
                .env("TSRS_CHECKER_ASSIGNMENT", assignment)
                .output()
                .unwrap();
            assert!(output.status.success(), "{assignment}: {output:?}");
        }
        return;
    };
    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true,"types":[],"checkers":2}}"#),
        ("/src/a.ts", "export const a = 1;"),
        ("/src/b.ts", "import { a } from './a'; export const b = a;"),
        ("/src/c.ts", "export const c = 1;"),
        ("/src/d.ts", "import { c } from './c'; export const d = c;"),
    ];
    let edited =
        [files[0], ("/src/a.ts", "// edited\nexport const a = 1;"), files[2], files[3], files[4]];
    let a = Path::from("/src/a.ts");

    let p = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    let (unassigned, _, reused) = p.reuse_program(&a, host_for(db, &edited), None, None);
    assert!(reused);
    assert!(
        unassigned.unwrap().pool().inherited_associations.is_none(),
        "the old pool had not assigned its files yet"
    );

    let associations = p.pool().state().associations.clone();
    assert_eq!(associations.len(), 4);
    let (cloned, _, reused) = p.reuse_program(&a, host_for(db, &edited), None, None);
    assert!(reused);
    let cloned = cloned.unwrap();
    assert_eq!(
        cloned.pool().inherited_associations.as_deref(),
        (assignment == "locality").then_some(associations.as_slice())
    );
    assert_eq!(cloned.pool().state().associations, associations);
}

// tsrs-only: a program made by `reuse_program` takes over the import graph of tsgo's default-pool slots
// (`Program::tsgo_import_adjacency`) and computes the same slots as a fresh program of the edited files, also when
// the edit changes the reparsed file's weight.
#[test]
fn a_reused_program_computes_the_tsgo_slots_of_a_fresh_one() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true,"types":[]}}"#),
        ("/src/a.ts", "export const a = 1;"),
        ("/src/b.ts", "import { a } from './a'; export const b = a;"),
        ("/src/c.ts", "import { b } from './b'; export const c = b;"),
        ("/src/d.ts", "export const d = 1;"),
        ("/src/e.ts", "import { d } from './d'; import { a } from './a'; export const e = d + a;"),
    ];
    let comment = format!("// {}\n", "x".repeat(20_000));
    let edited_a = format!("{comment}export const a = 1;");
    let edited =
        [files[0], ("/src/a.ts", edited_a.as_str()), files[2], files[3], files[4], files[5]];
    let by_path = |program: &Program| -> Vec<(String, (u32, u32))> {
        let mut slots: Vec<_> = tsrs_compiler::checkerpool::tsgo_default_check_slots(program)
            .into_iter()
            .map(|(file, slot)| (file.file_name().to_string(), slot))
            .collect();
        slots.sort();
        slots
    };

    let p = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    let before = by_path(&p);
    let (reused_program, _, reused) =
        p.reuse_program(&Path::from("/src/a.ts"), host_for(db, &edited), None, None);
    assert!(reused);
    let reused_program = reused_program.unwrap();
    assert!(Arc::ptr_eq(
        reused_program.tsgo_import_adjacency.get().unwrap(),
        p.tsgo_import_adjacency.get().unwrap()
    ));
    let fresh = by_path(
        &new_program(
            db,
            &tsrs_compiler::Context::default(),
            ProgramOptions::new(config_for(db, &edited), host_for(db, &edited)),
        )
        .unwrap(),
    );
    assert_ne!(before, fresh, "the edit must move a slot");
    assert_eq!(by_path(&reused_program), fresh);
}

// A spread lowered for ES2015 under a type assertion: the return's expression is a partially emitted expression
// around the synthesized `Object.assign` call. The printer's leading-newline check reads the comments at the
// synthesized node's position, of which Go's scanner yields none (position -1); tsrs panicked there.
#[test]
fn emit_of_a_synthesized_return_expression() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{ "compilerOptions": { "target": "es2015", "strict": true, "types": [] } }"#,
        ),
        ("/src/a.ts", "export function f(p: object) {\n    return { a: 1, ...p } as object;\n}\n"),
    ];
    let program = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    let written = Mutex::new(Vec::new());
    let write_file =
        |name: &str, text: &str, _: &mut tsrs_compiler::WriteFileData| -> Result<(), String> {
            written.lock().unwrap().push((name.to_string(), text.to_string()));
            Ok(())
        };
    program.emit(
        &Context::default(),
        &tsrs_compiler::EmitOptions { write_file: Some(&write_file), ..Default::default() },
    );
    // tsgo's output.
    assert_eq!(
        *written.lock().unwrap(),
        [(
            "/src/a.js".to_string(),
            "export function f(p) {\n    return Object.assign({ a: 1 }, p);\n}\n".to_string()
        )]
    );
}

// A file's JS transform, declaration transform, and printers share one emit context and resolver.
// Re-emitting through the same checker must not keep the prior file's scratch node builder or emit state.
#[test]
fn repeated_js_and_declaration_emit_with_shared_context() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":[],"target":"es2015","module":"commonjs","declaration":true,"sourceMap":true,"declarationMap":true},"files":["a.ts"]}"#,
        ),
        (
            "/src/a.ts",
            "export const value = { answer: 42 };\nexport function identity<T>(arg: T) { return arg; }\n",
        ),
    ];
    let program = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    let written = Mutex::new(Vec::<(String, String)>::new());
    let write_file =
        |name: &str, text: &str, _: &mut tsrs_compiler::WriteFileData| -> Result<(), String> {
            written.lock().unwrap().push((name.to_string(), text.to_string()));
            Ok(())
        };
    let options =
        tsrs_compiler::EmitOptions { write_file: Some(&write_file), ..Default::default() };
    program.emit(&Context::default(), &options);
    let first = written.lock().unwrap().clone();
    assert!(
        first.iter().any(|(name, body)| name.ends_with("a.js") && body.contains("exports.value"))
    );
    assert!(
        first.iter().any(|(name, body)| name.ends_with("a.d.ts") && body.contains("identity<T>"))
    );
    assert!(first.iter().any(|(name, _)| name.ends_with("a.js.map")));
    assert!(first.iter().any(|(name, _)| name.ends_with("a.d.ts.map")));

    written.lock().unwrap().clear();
    program.emit(&Context::default(), &options);
    assert_eq!(*written.lock().unwrap(), first);
    let released = Arc::downgrade(&program);
    drop(program);
    assert!(released.upgrade().is_none(), "emit must release its program");
}

// With project references and the source of referenced projects (the linter and the language server), module
// resolution goes through the dts faking host, whose file system panics in `get_accessible_entries`. tsrs listed the
// `types: ["*"]` type roots through that host and panicked with "should not be called by resolver"; Go lists them
// with the compiler host's file system (fileloader.go:293).
#[test]
fn wildcard_types_with_project_reference_sources() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":["*"]},"files":["index.ts"],"references":[{"path":"./ref"}]}"#,
        ),
        ("/src/index.ts", "export const value: number = fake;"),
        (
            "/src/ref/tsconfig.json",
            r#"{"compilerOptions":{"composite":true,"noLib":true},"files":["index.ts"]}"#,
        ),
        ("/src/ref/index.ts", "export const reference = 1;"),
        ("/src/node_modules/@types/fake/index.d.ts", "declare const fake: number;"),
        (
            "/src/node_modules/@types/fake/package.json",
            r#"{"name":"@types/fake","version":"1.0.0","types":"index.d.ts"}"#,
        ),
    ];
    let mut options = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
    options.use_source_of_project_reference = true;
    let program = new_program(db, &tsrs_compiler::Context::default(), options).unwrap();
    let mut file_names: Vec<_> =
        program.get_source_files().iter().map(|file| file.file_name()).collect();
    file_names.sort_unstable();
    assert_eq!(file_names, ["/src/index.ts", "/src/node_modules/@types/fake/index.d.ts"]);
    assert_eq!(program.get_program_diagnostics(), [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]);
}

// The loader's walk ahead takes a file only if the project it belongs to loads it. Here the root project allows
// JavaScript; the referenced project, whose source is used, does not.
#[test]
fn walk_ahead_follows_the_options_of_the_referenced_project() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":[],"allowJs":true},"files":["a.ts","b.ts"],"references":[{"path":"./ref"}]}"#,
        ),
        ("/src/a.ts", "import { x } from './ref/x.js';\nexport const a = x;"),
        ("/src/b.ts", "export const b = 1;"),
        (
            "/src/ref/tsconfig.json",
            r#"{"compilerOptions":{"composite":true,"noLib":true,"types":[]},"files":["index.ts","x.js"]}"#,
        ),
        ("/src/ref/index.ts", "export {};"),
        ("/src/ref/x.js", "export const x = 1;"),
    ];
    let host = Arc::new(CancellingCompilerHost {
        inner: host_for(db, &files),
        cancel: None,
        reads: AtomicUsize::new(0),
    });
    let mut options =
        ProgramOptions::new(config_for(db, &files), Arc::clone(&host) as Arc<dyn CompilerHost>);
    options.use_source_of_project_reference = true;
    let program = new_program(db, &tsrs_compiler::Context::default(), options).unwrap();
    let file_names: Vec<_> =
        program.get_source_files().iter().map(|file| file.file_name()).collect();
    assert_eq!(file_names, ["/src/a.ts", "/src/b.ts"]);
    assert_eq!(host.reads.load(Ordering::SeqCst), 2, "ref/x.js was parsed though it is not loaded");
}

#[test]
fn a_declaration_piece_returns_its_cached_diagnostics() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"strict":true},"files":["types.d.ts","augment.d.ts"]}"#,
        ),
        (
            "/src/types.d.ts",
            "interface Base { job: string }\ninterface Service extends Base {}\ninterface Options<T> {}\ninterface Other<T> {}",
        ),
        (
            "/src/augment.d.ts",
            "interface Service { job?: string }\ninterface Options<U> {}\ninterface Other<U> {}",
        ),
    ];
    let program = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    program.bind_source_files();
    let ctx = Context::default();
    let types = program.get_source_file("/src/types.d.ts").unwrap();
    let augment = program.get_source_file("/src/augment.d.ts").unwrap();
    let mut worker = tsrs_checker::new_checker(&db.checker, program);
    worker.get_diagnostics_exported(&ctx, augment);
    let (diagnostics, _) = worker.check_source_file_piece(&ctx, types, 1..3);
    let reports: Vec<_> = diagnostics.iter().map(|d| (d.file(), d.pos(), d.code())).collect();
    let name_pos = |name| types.text().find(name).map(|i| i as u32);
    assert_eq!(
        reports,
        [(Some(types), name_pos("Service"), 2430), (Some(types), name_pos("Options"), 2428),]
    );
}

// program_test.go: TestUpdateProgramCommonJSFile
#[test]
fn update_program_common_js_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let config_file = r#"{"compilerOptions":{"allowJs":true,"noLib":true},"files":["index.js"]}"#;
    let files = [("/src/tsconfig.json", config_file), ("/src/index.js", "exports.a = 1;")];
    let mut program = new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    program.bind_source_files();

    let mut update = |content: &str| {
        let files = [("/src/tsconfig.json", config_file), ("/src/index.js", content)];
        let (updated, _, reused) = program.update_program(
            &Context::default(),
            &Path::from("/src/index.js"),
            host_for(db, &files),
            None,
            None,
        );
        program = updated.unwrap();
        program.bind_source_files();
        reused
    };

    assert!(update("exports.a = 2;"), "editing a CommonJS file should reuse the program");
    assert!(
        !update("var a = 2;"),
        "a CommonJS file becoming a script should not reuse the program"
    );
    assert!(
        !update("exports.a = 2;"),
        "a script becoming a CommonJS file should not reuse the program"
    );
}

// program_test.go cancellingCompilerHost: cancels on every file it gives out.
struct CancellingCompilerHost<'db> {
    inner: Arc<dyn CompilerHost<'db> + 'db>,
    cancel: Option<tsrs_core::context::CancelFunc>,
    reads: AtomicUsize,
}

impl<'db> CompilerHost<'db> for CancellingCompilerHost<'db> {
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
    fn get_source_file(
        &self,
        opts: tsrs_ast::SourceFileParseOptions,
    ) -> Option<P<'db, tsrs_ast::SourceFile<'db>>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let file = self.inner.get_source_file(opts);
        if let Some(cancel) = &self.cancel {
            cancel.call();
        }
        file
    }
    fn get_content_mapped_source_files(
        &self,
        parse_options: tsrs_ast::SourceFileParseOptions,
        mapper: &tsrs_tsoptions::Mapper,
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
    ) -> Option<P<'db, tsoptions::ParsedCommandLine<'db>>> {
        self.inner.get_resolved_project_reference(file_name, path)
    }
}

fn two_file_config<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    code: (&str, &str),
) -> (P<'db, tsoptions::ParsedCommandLine<'db>>, Arc<dyn CompilerHost<'db> + 'db>) {
    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts","b.ts"]}"#),
        ("/src/a.ts", code.0),
        ("/src/b.ts", code.1),
    ];
    (config_for(db, &files), host_for(db, &files))
}

// program_test.go TestProgramLoadingStopsOnCancellation: loading stops at the file being read when the context is
// cancelled, and a program is not made; an already cancelled context reads nothing.
#[test]
fn program_loading_stops_on_cancellation() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let (config, inner) = two_file_config(db, ("export const a = 1;", "export const b = 2;"));
    let (ctx, cancel) = Context::default().with_cancel();
    let host = Arc::new(CancellingCompilerHost {
        inner,
        cancel: Some(cancel),
        reads: AtomicUsize::new(0),
    });
    let mut opts = ProgramOptions::new(config, Arc::clone(&host) as Arc<dyn CompilerHost>);
    opts.single_threaded = tsrs_core::Tristate::True;
    assert_eq!(new_program(db, &ctx, opts).err(), Some(tsrs_core::context::ContextError::Canceled));
    assert_eq!(host.reads.load(Ordering::SeqCst), 1);

    let opts = ProgramOptions::new(config, Arc::clone(&host) as Arc<dyn CompilerHost>);
    assert_eq!(new_program(db, &ctx, opts).err(), Some(tsrs_core::context::ContextError::Canceled));
    assert_eq!(host.reads.load(Ordering::SeqCst), 1);
}

// program_test.go TestProgramSharedData (its cancellation part): updating with a cancelled context acquires nothing.
#[test]
fn update_program_with_cancelled_context() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let (config, host) = two_file_config(db, ("export const a = 1;", "export const b = 2;"));
    let p = new_program(db, &Context::default(), ProgramOptions::new(config, Arc::clone(&host)))
        .unwrap();
    let (ctx, cancel) = Context::default().with_cancel();
    cancel.call();
    let (cancelled, acquired, reused) =
        p.update_program(&ctx, &Path::from("/src/a.ts"), host, None, None);
    assert_eq!(cancelled.err(), Some(tsrs_core::context::ContextError::Canceled));
    assert!(acquired.is_none());
    assert!(!reused);
}

// checkerpool_test.go TestCheckerGroupStopsOnCancellation: a checker group stops at the next file.
#[test]
fn checker_group_stops_on_cancellation() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let (config, host) = two_file_config(db, ("export const a = 1;", "export const b = 2;"));
    let mut opts = ProgramOptions::new(config, host);
    opts.single_threaded = tsrs_core::Tristate::True;
    let program = new_program(db, &Context::default(), opts).unwrap();
    let (ctx, cancel) = Context::default().with_cancel();
    let visited = AtomicUsize::new(0);
    assert!(program.for_each_checker_group(&ctx, program.get_source_files(), |c, _, file| {
        visited.fetch_add(1, Ordering::SeqCst);
        cancel.call();
        let _ = c.get_diagnostics_exported(&ctx, file);
    }));
    assert_eq!(visited.load(Ordering::SeqCst), 1);
}

// checkerpool_test.go TestSemanticDiagnosticsWithCancelledContext: a cancelled context gives no diagnostics, and a
// later call with a live one gives them all.
#[test]
fn semantic_diagnostics_with_cancelled_context() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for single_threaded in [tsrs_core::Tristate::True, tsrs_core::Tristate::False] {
        let (config, host) =
            two_file_config(db, ("export const a: string = 1;", "export const b: string = 2;"));
        let mut opts = ProgramOptions::new(config, host);
        opts.single_threaded = single_threaded;
        let program = new_program(db, &Context::default(), opts).unwrap();
        let (ctx, cancel) = Context::default().with_cancel();
        cancel.call();
        assert_eq!(program.get_semantic_diagnostics(&ctx, None).len(), 0, "{single_threaded:?}");
        assert_eq!(
            program.get_semantic_diagnostics(&Context::default(), None).len(),
            2,
            "{single_threaded:?}"
        );
    }
}

// emit_test.go TestEmitStopsWritingOnCancellation: the emit writes no file after the context is cancelled and gives
// no result.
#[test]
fn emit_stops_writing_on_cancellation() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"declaration":true,"sourceMap":true},"files":["a.ts","b.ts"]}"#,
        ),
        ("/src/a.ts", "export const a = 1;"),
        ("/src/b.ts", "export const b = 2;"),
    ];
    let mut opts = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
    opts.single_threaded = tsrs_core::Tristate::True;
    let program = new_program(db, &Context::default(), opts).unwrap();
    let (ctx, cancel) = Context::default().with_cancel();
    let writes = AtomicUsize::new(0);
    let write_file =
        |_: &str, _: &str, _: &mut tsrs_compiler::WriteFileData| -> Result<(), String> {
            writes.fetch_add(1, Ordering::SeqCst);
            cancel.call();
            Ok(())
        };
    let result = program.emit(
        &ctx,
        &tsrs_compiler::EmitOptions { write_file: Some(&write_file), ..Default::default() },
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1, "wrote files after cancellation");
    assert!(result.is_none(), "cancelled emit returned a completed result");
}

const SPLIT_CANCEL_CHILD: &str = "TSRS_SPLIT_CANCEL_TEST";

// tsrs-only (splitcheck.rs): with stealing, a declaration file is checked in pieces, the owner taking the pieces no
// other checker has started. A cancellation that comes while the owner checks its first piece must not make it check
// another piece with the checker that saw the cancellation ("Checker was previously cancelled"); Go's pool, which has
// no pieces, stops before the next file. A child process runs the check: fast mode and the forced split are read once
// per process. The other checker is busy with `work.ts` while the owner checks its first piece, so the owner takes the
// second; the cancellation comes from a timer, so a slow start can only make the test pass without the split.
#[test]
fn a_cancelled_split_check_stops_the_owner() {
    use std::fmt::Write as _;
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    if std::env::var_os(SPLIT_CANCEL_CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "program_test::a_cancelled_split_check_stops_the_owner",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SPLIT_CANCEL_CHILD, "1")
            .env("TSRS_FAST", "1")
            .env("TSRS_SPLIT_FILES", "force:2")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed;"), "the child must run the check:\n{stdout}");
        return;
    }
    let count = |name: &str, default: usize| {
        std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
    };
    let (decls, statements, delay_ms) = (
        count("SPLIT_DECLS", 40000),
        count("SPLIT_STATEMENTS", 24000),
        count("SPLIT_DELAY_MS", 250),
    );
    let mut big = String::new();
    for i in 0..decls {
        let _ = writeln!(
            big,
            "export declare const v{i}: {{ a: {{ b: number }}; c: [string, number] }};"
        );
    }
    let mut work = String::new();
    for i in 0..statements {
        let _ = writeln!(
            work,
            "export const w{i} = {{ a: {{ b: {i} }}, c: [\"s\", {i}] as [string, number] }};"
        );
    }
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"checkers":2},"files":["big.d.ts","work.ts"]}"#,
        ),
        ("/src/big.d.ts", big.as_str()),
        ("/src/work.ts", work.as_str()),
    ];
    let program = new_program(
        db,
        &Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    program.bind_source_files();
    let (ctx, cancel) = Context::default().with_cancel();
    let timer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms as u64));
        cancel.call();
    });
    let start = std::time::Instant::now();
    let _ = program.get_semantic_diagnostics(&ctx, None);
    println!("checked in {:?}", start.elapsed());
    timer.join().unwrap();
}

const RENEW_CHILD: &str = "TSRS_RENEW_CHECKERS_TEST";

// tsrs-only: `renew_checkers` also renews a checker that only checked a piece of one of the files (splitcheck.rs), and
// the next pass can share the files between the checkers as the first one did. A child process runs the checks: fast
// mode and the forced split are read once per process.
#[test]
fn renewed_checkers_forget_the_pieces_they_checked() {
    use std::fmt::Write as _;
    use std::sync::Condvar;
    use std::time::Duration;

    if std::env::var_os(RENEW_CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "program_test::renewed_checkers_forget_the_pieces_they_checked",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(RENEW_CHILD, "1")
            .env("TSRS_FAST", "1")
            .env("TSRS_SPLIT_FILES", "force:2,stats")
            .output()
            .unwrap();
        let (stdout, stderr) =
            (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "{stdout}{stderr}");
        assert!(stdout.contains("1 passed;"), "the child must run the check:\n{stdout}");
        // Two passes over each program, and both split the file.
        let programs = stdout.lines().filter(|line| line.contains("checked a program")).count();
        let splits = stderr.matches("split check: 1 files, 2 pieces").count();
        assert_eq!(splits, 2 * programs, "{stdout}{stderr}");
        return;
    }
    // The owner takes a piece that the other checker does not start in time, which a busy machine can cause. Each
    // attempt's file is longer, up to a limit, so that a checker that starts late still gets its piece. The attempts are
    // few because their programs are never freed.
    let mut big = String::new();
    for attempt in 0..12 {
        if attempt < 10 {
            for i in attempt * 20000..(attempt + 1) * 20000 {
                let _ =
                    writeln!(big, "export declare const v{i}: {{ a: {{ b: number }}; c: [{i}] }};");
            }
        }
        let files = [
            (
                "/src/tsconfig.json",
                r#"{"compilerOptions":{"noLib":true,"checkers":2},"files":["big.d.ts","work.ts"]}"#,
            ),
            ("/src/big.d.ts", big.as_str()),
            ("/src/work.ts", "export const w = 1;\n"),
        ];
        let config_storage = tsrs_compiler::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config_storage);
        let options = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
        let program = new_program(db, &Context::default(), options).unwrap();
        let type_counts = || {
            let counts = Mutex::new([0; 2]);
            program.for_each_checker_parallel(|index, checker| {
                counts.lock().unwrap()[index] = checker.type_count;
            });
            counts.into_inner().unwrap()
        };
        let check = || {
            let context = Context::default();
            // Each checker waits at its file until the other is at the other file. Without this, one that is done
            // could steal the other's file and own both, and a pass with one active checker splits nothing.
            let (arrived, both_arrived) = (Mutex::new(0), Condvar::new());
            assert!(program.for_each_checker_group_with_post(
                &context,
                program.get_source_files(),
                true,
                true,
                |checker, _, file| {
                    let mut count = arrived.lock().unwrap();
                    *count += 1;
                    both_arrived.notify_all();
                    let (count, wait) = both_arrived
                        .wait_timeout_while(count, Duration::from_mins(1), |count| *count < 2)
                        .unwrap();
                    drop(count);
                    assert!(!wait.timed_out(), "one checker got both files");
                    program.get_semantic_diagnostics_with_checker(&context, checker, file);
                },
                |_, _| {},
            ));
        };
        let fresh = type_counts();
        check();
        let has_helper = type_counts().iter().all(|&count| count > fresh[0] + 1000);
        program.renew_checkers(&[program.get_source_file("/src/big.d.ts").unwrap()]);
        let renewed = type_counts();
        check();
        println!("checked a program");
        if has_helper {
            assert_eq!(renewed, fresh, "both checkers checked a piece");
            return;
        }
    }
    panic!("the other checker never checked a piece");
}

// A file system that records the paths `file_exists` is asked about and cancels the context at the first path that
// starts with `cancel_at`.
struct ProbeFs {
    inner: Arc<dyn FS>,
    cancel_at: &'static str,
    cancel: tsrs_core::context::CancelFunc,
    probes: Mutex<Vec<String>>,
}

impl FS for ProbeFs {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.inner.use_case_sensitive_file_names()
    }
    fn file_exists(&self, path: &str) -> bool {
        self.probes.lock().unwrap().push(path.to_string());
        if path.starts_with(self.cancel_at) {
            self.cancel.call();
        }
        self.inner.file_exists(path)
    }
    fn read_file(&self, path: &str) -> Option<String> {
        self.inner.read_file(path)
    }
    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.write_file(path, data)
    }
    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.append_file(path, data)
    }
    fn remove(&self, path: &str) -> Result<(), String> {
        self.inner.remove(path)
    }
    fn chtimes(
        &self,
        path: &str,
        a_time: std::time::SystemTime,
        m_time: std::time::SystemTime,
    ) -> Result<(), String> {
        self.inner.chtimes(path, a_time, m_time)
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.inner.directory_exists(path)
    }
    fn get_accessible_entries(&self, path: &str) -> tsrs_vfs::Entries {
        self.inner.get_accessible_entries(path)
    }
    fn stat(&self, path: &str) -> Option<tsrs_vfs::FileInfo> {
        self.inner.stat(path)
    }
    fn realpath(&self, path: &str) -> String {
        self.inner.realpath(path)
    }
}

// Loads `files` with a host whose file system cancels at the first `file_exists` of a path starting with
// `cancel_at`, and returns the paths under `under` it was asked about.
fn probes_until_cancelled(
    files: &[(&str, &str)],
    cancel_at: &'static str,
    under: &str,
    single_threaded: bool,
) -> Vec<String> {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let (ctx, cancel) = Context::default().with_cancel();
    let fs = Arc::new(ProbeFs {
        inner: Arc::new(vfstest::from_map(files.iter().map(|&(k, v)| (k, v)), true)),
        cancel_at,
        cancel,
        probes: Mutex::new(Vec::new()),
    });
    let host = new_compiler_host(db, "/", Arc::clone(&fs) as Arc<dyn FS>, "", None, None, None);
    let mut opts = ProgramOptions::new(config_for(db, files), host);
    if single_threaded {
        opts.single_threaded = tsrs_core::Tristate::True;
    } else {
        // Rounds of two files or more go to the worker pool, which resolves a parsed file's imports ahead.
        opts.single_threaded = tsrs_core::Tristate::False;
    }
    assert_eq!(new_program(db, &ctx, opts).err(), Some(tsrs_core::context::ContextError::Canceled));
    let probes = fs.probes.lock().unwrap();
    probes.iter().filter(|p| p.starts_with(under)).cloned().collect()
}

// fileloader.go processAllProgramFiles: once the context is cancelled, the root files after the current one are not
// looked up.
#[test]
fn root_file_lookups_stop_on_cancellation() {
    let roots: Vec<String> = (0..8).map(|i| format!("r{i}.ts")).collect();
    let config = format!(r#"{{"compilerOptions":{{"noLib":true,"types":[]}},"files":{roots:?}}}"#);
    let mut files = vec![("/src/tsconfig.json", config.as_str())];
    let paths: Vec<String> = roots.iter().map(|r| format!("/src/{r}")).collect();
    files.extend(paths.iter().map(|p| (p.as_str(), "export {};")));
    assert_eq!(probes_until_cancelled(&files, "/src/r", "/src/r", true), ["/src/r0.ts"]);
}

// fileloader.go resolveImportsAndModuleAugmentations checks the context before each module name; so does the
// resolution a parallel round does ahead for a parsed file: once the first import's lookup cancels, no later import
// is resolved.
#[test]
fn import_resolution_ahead_stops_on_cancellation() {
    let imports = (0..8).map(|i| format!("import \"./m{i}\";\n")).collect::<Vec<_>>().concat();
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":[]},"files":["a.ts","b.ts"]}"#,
        ),
        ("/src/a.ts", imports.as_str()),
        ("/src/b.ts", "export {};"),
    ];
    let probes = probes_until_cancelled(&files, "/src/m0", "/src/m", false);
    assert!(probes.iter().any(|p| p.starts_with("/src/m0")), "{probes:?}");
    assert!(probes.iter().all(|p| p.starts_with("/src/m0")), "{probes:?}");
}

// A compiler host that cancels its context on the first resolution trace. The loader writes the traces of a task
// after the walk that collects the files has passed its cancellation check for that task. Here the only traces are
// those of the automatic type reference directives, the last task, so the cancellation is first seen by
// `new_program`'s last check.
struct CancelOnTraceHost<'db> {
    inner: Arc<dyn CompilerHost<'db> + 'db>,
    cancel: tsrs_core::context::CancelFunc,
}

impl<'db> CompilerHost<'db> for CancelOnTraceHost<'db> {
    fn fs(&self) -> &dyn FS {
        self.inner.fs()
    }
    fn default_library_path(&self) -> &str {
        self.inner.default_library_path()
    }
    fn get_current_directory(&self) -> &str {
        self.inner.get_current_directory()
    }
    fn trace(&self, _msg: &'static tsrs_diagnostics::Message, _args: &[&dyn std::fmt::Display]) {
        self.cancel.call();
    }
    fn get_source_file(
        &self,
        opts: tsrs_ast::SourceFileParseOptions,
    ) -> Option<P<'db, tsrs_ast::SourceFile<'db>>> {
        self.inner.get_source_file(opts)
    }
    fn get_content_mapped_source_files(
        &self,
        parse_options: tsrs_ast::SourceFileParseOptions,
        mapper: &tsrs_tsoptions::Mapper,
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
    ) -> Option<P<'db, tsoptions::ParsedCommandLine<'db>>> {
        self.inner.get_resolved_project_reference(file_name, path)
    }
}

// tsrs-only (Go leaves a cancelled program to the GC): a program cancelled after its files were collected is freed
// before `new_program` returns, so nothing keeps its compiler host.
#[test]
fn a_program_cancelled_late_releases_its_host() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":["missing"],"traceResolution":true},"files":["a.ts"]}"#,
        ),
        ("/src/a.ts", "export {};"),
    ];
    let (ctx, cancel) = Context::default().with_cancel();
    let host = Arc::new(CancelOnTraceHost { inner: host_for(db, &files), cancel });
    let mut opts =
        ProgramOptions::new(config_for(db, &files), Arc::clone(&host) as Arc<dyn CompilerHost>);
    opts.single_threaded = tsrs_core::Tristate::True;
    assert_eq!(new_program(db, &ctx, opts).err(), Some(tsrs_core::context::ContextError::Canceled));
    assert_eq!(Arc::strong_count(&host), 1, "the cancelled program still holds its host");
}

// includeprocessor.go addProcessingDiagnosticsForFileCasing (the tsc/forceConsistentCasingInFileNames scenarios): two
// files whose names differ only in casing on a case-sensitive file system. When the casing already in the program was
// imported by a file, the later one gets TS1261; otherwise TS1149.
#[test]
fn file_name_casing_conflict_names_the_already_included_import() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (import, roots, code) in
        [("./D", r#""c.ts", "d.ts""#, 1261), ("./d", r#""D.ts", "c.ts""#, 1149)]
    {
        let config = format!(r#"{{"compilerOptions":{{"noLib":true}},"files":[{roots}]}}"#);
        let c = format!(r#"import {{}} from "{import}";"#);
        let files = [
            ("/src/tsconfig.json", config.as_str()),
            ("/src/D.ts", "export const x = 10;"),
            ("/src/d.ts", "export const y = 20;"),
            ("/src/c.ts", c.as_str()),
        ];
        let program = new_program(
            db,
            &tsrs_compiler::Context::default(),
            ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
        )
        .unwrap();
        let c_ts = program.get_source_file("/src/c.ts").unwrap();
        let codes: Vec<i32> =
            program.get_include_processor_diagnostics(c_ts).iter().map(|d| d.code()).collect();
        assert_eq!(codes, [code], "c.ts imports {import}, files [{roots}]");
    }
}

#[test]
fn relation_caches_belong_to_each_checker() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", "interface A { a: string; b: number } interface B { a: string }"),
    ];
    let ctx = Context::default();
    let program =
        new_program(db, &ctx, ProgramOptions::new(config_for(db, &files), host_for(db, &files)))
            .unwrap();
    program.bind_source_files();
    let locals = program.get_source_file("/src/a.ts").unwrap().locals().unwrap();
    let mut seed = tsrs_checker::new_checker(&db.checker, program.checker_host());
    let a = seed.get_declared_type_of_symbol_exported(locals.lookup("A").unwrap());
    let b = seed.get_declared_type_of_symbol_exported(locals.lookup("B").unwrap());
    assert!(seed.is_type_assignable_to_exported(a, b));
    let seed_entries = seed.relation_cache_entries();
    assert!(seed_entries > 0);

    let mut fork = tsrs_checker::Checker::fork(&mut seed);
    assert_eq!(fork.relation_cache_entries(), 0);
    assert!(!fork.is_type_assignable_to_exported(b, a));
    assert!(fork.relation_cache_entries() > 0);
    assert_eq!(seed.relation_cache_entries(), seed_entries);
    fork.clear_relation_caches();
    assert_eq!(fork.relation_cache_entries(), 0);
    assert_eq!(seed.relation_cache_entries(), seed_entries);
    assert!(fork.is_type_assignable_to_exported(a, b));
    assert!(!fork.is_type_assignable_to_exported(b, a));
}

#[test]
fn resolution_keys_borrow_the_parsed_names_across_file_replacement() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);
    let ctx = Context::default();
    let source = r#"/// <reference types="dep" />
import { value } from "./d\u0065p.js";
export const result = value;"#;
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"module":"nodenext"},"files":["index.ts"]}"#,
        ),
        ("/src/index.ts", source),
        ("/src/dep.ts", "export const value = 1;"),
        ("/src/node_modules/@types/dep/index.d.ts", "export {};"),
    ];
    for mode in [tsrs_core::Tristate::True, tsrs_core::Tristate::False] {
        let mut opts = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
        opts.regions = Some(Arc::new(tsrs_compiler::ProgramRegions::default()));
        opts.single_threaded = mode;
        let program = new_program(db, &ctx, opts).unwrap();
        let file = program.get_source_file("/src/index.ts").unwrap();
        let key = *program.get_resolved_modules()[file.path()].keys().next().unwrap();
        let directive =
            *program.get_resolved_type_reference_directives()[file.path()].keys().next().unwrap();
        assert_eq!(key.name(), "./dep.js");
        assert!(std::ptr::eq(key.name(), file.imports()[0].text()));
        assert!(std::ptr::eq(
            directive.name(),
            file.type_reference_directives()[0].file_name.as_str()
        ));

        let edited = format!("\n{source}");
        let updated = [files[0], (files[1].0, edited.as_str()), files[2], files[3]];
        let (next, changed, reused) =
            program.reuse_program(file.path(), host_for(db, &updated), None, None);
        assert!(reused);
        let next = next.unwrap();
        let changed = changed.unwrap();
        drop(program);
        assert_ne!(changed, file);
        assert!(next.get_resolved_modules()[changed.path()][&key].is_resolved());
        assert!(
            next.get_resolved_type_reference_directives()[changed.path()][&directive].is_resolved()
        );
    }
}
