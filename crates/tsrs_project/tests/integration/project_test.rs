// Port of project/project_test.go. Only the TestProjectProgramUpdateKind subtest on synthetic imports is ported.

use tsrs_core::context::Context;
use tsrs_core::tspath::Path;
use tsrs_lsproto as lsproto;
use tsrs_project::ProgramUpdateKind;

use crate::projecttestutil::setup;

fn ctx() -> Context {
    Context::background()
}

// projecttestutil.go:281 WithRequestID(t.Context())
fn request_ctx() -> Context {
    let (ctx, cancel) = Context::background().with_cancel();
    let _ = std::mem::ManuallyDrop::new(cancel);
    tsrs_core::context::with_request_id(&ctx, "0")
}

// project_test.go:88 TestProjectProgramUpdateKind/Cloned on change to file with unchanged synthetic imports
#[test]
fn project_program_update_kind_cloned_on_change_to_file_with_unchanged_synthetic_imports() {
    tsrs_compiler::with_session(|db| {
        let files = [
            (
                "/src/tsconfig.json",
                r#"{"compilerOptions": {"module": "esnext", "moduleResolution": "bundler", "jsx": "react-jsx", "importHelpers": true, "noEmit": true}}"#,
            ),
            ("/src/index.tsx", "export const a = <div />;"),
            ("/src/node_modules/react/package.json", r#"{"name": "react", "version": "1.0.0"}"#),
            (
                "/src/node_modules/react/jsx-runtime.d.ts",
                "export declare function jsx(...args: any[]): any;\ndeclare global { namespace JSX { interface IntrinsicElements { [name: string]: any } } }",
            ),
            (
                "/src/node_modules/tslib/package.json",
                r#"{"name": "tslib", "version": "1.0.0", "types": "tslib.d.ts"}"#,
            ),
            ("/src/node_modules/tslib/tslib.d.ts", "export {};"),
        ];
        let (session, _) = setup(db, &files);
        let uri = lsproto::DocumentUri("file:///src/index.tsx".to_string());
        session.did_open_file(
            db,
            &ctx(),
            uri.clone(),
            1,
            files[1].1.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT_REACT,
        );
        session.get_language_service(db, &ctx(), &uri).unwrap();

        let change = |version: i32, text: &str| {
            session.did_change_file(
                db,
                &ctx(),
                uri.clone(),
                version,
                vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                    whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                        text: text.to_string(),
                    }),
                    ..Default::default()
                }],
            );
            session.get_language_service(db, &ctx(), &uri).unwrap().get_program().to_arc()
        };
        let update_kind = || {
            session
                .snapshot()
                .project_collection
                .configured_project(&Path::from("/src/tsconfig.json"))
                .unwrap()
                .program_update_kind
        };

        let program = change(2, "export const a = <span />;");
        assert_eq!(update_kind(), ProgramUpdateKind::Cloned);
        let file = program.get_source_file("/src/index.tsx").unwrap();
        let (_, jsx_specifier) = program.get_jsx_runtime_import_specifier(file.path());
        assert_eq!(tsrs_ast::get_source_file_of_node(jsx_specifier), Some(file));
        assert_eq!(
            tsrs_ast::get_source_file_of_node(
                program.get_import_helpers_import_specifier(file.path())
            ),
            Some(file)
        );
        assert_eq!(program.get_semantic_diagnostics(&request_ctx(), Some(file)).len(), 0);

        change(3, "/** @jsxImportSource preact */\nexport const a = <span />;");
        assert_ne!(update_kind(), ProgramUpdateKind::Cloned);
        session.close();
    });
}

// The standard library contributes both scripts and global augmentations.
// Keep an earlier program alive while a later edit changes its own globals.
#[test]
fn library_globals_follow_contributing_files() {
    tsrs_compiler::with_session(|db| {
        let initial = "export const result: number = [\"ok\"].length;";
        let files = [
            (
                "/src/tsconfig.json",
                r#"{"compilerOptions":{"target":"esnext","types":[],"strict":true,"skipLibCheck":true}}"#,
            ),
            ("/src/index.ts", initial),
        ];
        let (session, _) = setup(db, &files);
        let uri = lsproto::DocumentUri("file:///src/index.ts".to_string());
        session.did_open_file(
            db,
            &ctx(),
            uri.clone(),
            1,
            initial.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let current =
            || session.get_language_service(db, &ctx(), &uri).unwrap().get_program().to_arc();
        let read = |program: &tsrs_compiler::Program<'_>| {
            let file = program.get_source_file("/src/index.ts").unwrap();
            let diagnostics = program.get_semantic_diagnostics(&ctx(), Some(file));
            let globals = program.with_type_checker(&ctx(), Some(file), |c| {
                let global_this = c
                    .get_global_symbol_exported("globalThis", tsrs_ast::SymbolFlags::Value, None)
                    .unwrap();
                let array = c
                    .get_global_symbol_exported("Array", tsrs_ast::SymbolFlags::Type, None)
                    .unwrap();
                (c.owner_id(), global_this.key(), array.key())
            });
            (globals, diagnostics.iter().map(|d| d.code()).collect::<Vec<_>>())
        };
        let original = current();
        let (first, diagnostics) = read(&original);
        assert_eq!(diagnostics, [] as [i32; 0]);
        let change = |version, text: &str| {
            session.did_change_file(
                db,
                &ctx(),
                uri.clone(),
                version,
                vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                    whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                        text: text.to_string(),
                    }),
                    ..Default::default()
                }],
            );
            read(&current())
        };
        let (second, diagnostics) = change(2, "export const result: string = [\"ok\"][0];");
        assert_eq!(diagnostics, [] as [i32; 0]);
        assert_ne!(first.0, second.0);
        if tsrs_vfs::bundled::EMBEDDED && !tsrs_core::sharedgraph::COMPILED_IN {
            assert_eq!(first.1, second.1);
            assert_eq!(first.2, second.2);
        }
        let (augmented, diagnostics) = change(
            3,
            "declare global { interface Array<T> { sample(): T; } }\nexport const result: string = [\"ok\"].sample();",
        );
        assert_eq!(diagnostics, [] as [i32; 0]);
        assert_ne!(second.2, augmented.2);
        assert_eq!(change(4, "export const result: string = [\"ok\"].sample();").1, [2339]);
        assert_eq!(
            change(
                5,
                "interface Array<T> { sample(): T; }\nconst result: number = [\"ok\"].sample();"
            )
            .1,
            [2322]
        );
        assert_eq!(change(6, "export const result: string = [\"ok\"].sample();").1, [2339]);
        assert_eq!(
            change(7, "export const result: number = [\"ok\"].map(x => x.length)[0];").1,
            [] as [i32; 0]
        );
        std::thread::scope(|scope| {
            let old = scope.spawn(|| read(&original));
            assert_eq!(
                change(8, "export const result: number = [\"ok\"].map(x => x)[0];").1,
                [2322]
            );
            let (previous, diagnostics) = old.join().unwrap();
            assert_eq!(diagnostics, [] as [i32; 0]);
            assert_eq!(first.2, previous.2);
        });
        session.close();
    });
}

// Model a late member colliding with an already merged library symbol.
// Check the publisher and the next reader independently. All declarations
// of the merged interface must follow the checker-local copy in one hop.
#[test]
fn a_late_merge_leaves_the_shared_library_unchanged() {
    use tsrs_ast::{SymbolFlags, SymbolTable};
    tsrs_compiler::with_session(|db| {
        let files = [
            (
                "/src/tsconfig.json",
                r#"{"compilerOptions":{"target":"esnext","types":[],"skipLibCheck":true}}"#,
            ),
            ("/src/index.ts", "export {};"),
        ];
        let (session, _) = setup(db, &files);
        let uri = lsproto::DocumentUri("file:///src/index.ts".to_string());
        session.did_open_file(
            db,
            &ctx(),
            uri.clone(),
            1,
            "export {};".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let mut previous = None;
        for version in 1..=2 {
            if version > 1 {
                session.did_change_file(
                    db,
                    &ctx(),
                    uri.clone(),
                    version,
                    vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                        whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                            text: "export const item = 1;".into(),
                        }),
                        ..Default::default()
                    }],
                );
            }
            let service = session.get_language_service(db, &ctx(), &uri).unwrap();
            let program = service.get_program();
            let file = program.get_source_file("/src/index.ts").unwrap();
            program.with_type_checker(&ctx(), Some(file), |c| {
                let array = c.get_global_symbol_exported("Array", SymbolFlags::Type, None).unwrap();
                let key = "__lateMember";
                assert!(array.members().unwrap().lookup(key).is_none());
                let original = array
                    .declarations()
                    .iter()
                    .filter_map(|node| node.symbol())
                    .find(|&symbol| c.get_merged_symbol(symbol) == array && symbol != array)
                    .unwrap();
                let extension = c.new_symbol(SymbolFlags::Interface, "Array");
                let member = c.new_symbol(SymbolFlags::Property, key);
                extension.set_members(
                    c.db.config,
                    Some(SymbolTable::from_entries(c.db.config, [(key, member)].into_iter())),
                );
                let combined = c.merge_symbol(array, extension, false);
                assert_eq!(combined.members().unwrap().lookup(key), Some(member));
                assert_eq!(c.get_merged_symbol(original), combined);
                if tsrs_vfs::bundled::EMBEDDED && !tsrs_core::sharedgraph::COMPILED_IN {
                    assert_ne!(combined, array);
                    assert!(array.members().unwrap().lookup(key).is_none());
                    assert_eq!(c.get_merged_symbol(array), combined);
                    // Another collision through the old handle must keep
                    // the first addition and reuse the private symbol.
                    let next = c.new_symbol(SymbolFlags::Interface, "Array");
                    assert_eq!(c.merge_symbol(array, next, false), combined);
                    assert_eq!(c.get_merged_symbol(next), combined);
                    assert_eq!(combined.members().unwrap().lookup(key), Some(member));
                    if let Some(first) = previous.replace(array.key()) {
                        assert_eq!(first, array.key());
                    }
                }
            });
        }
        session.close();
    });
}
