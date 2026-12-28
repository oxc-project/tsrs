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
