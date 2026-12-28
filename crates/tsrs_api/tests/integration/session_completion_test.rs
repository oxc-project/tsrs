// Three tests of tsc/internal/api/session_completion_test.go: preparing auto-imports while creating programs takes
// one snapshot clone, an unprepared file rejects the update, and a completion with symbols in a file that already
// imports from the module it suggests does not deadlock.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use tsrs_api::handler::ErrorKind;
use tsrs_core::Tristate;
use tsrs_core::json::Value;
use tsrs_ls::autoimport::ProjectID;
use tsrs_ls::lsutil::UserPreferences;

use crate::session_snapshot_filesystem_test::{
    Lsp, assert_single_reference, file_uri, get, id, snapshot_fs,
};

// TestSnapshotCreatesProgramsAndPreparesAutoImportsInOneClone
#[test]
fn snapshot_creates_programs_and_prepares_auto_imports_in_one_clone() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        for operation in ["create", "update", "snapshot filesystem"] {
            let lsp = Lsp::new(
                db,
                &[
                    ("/home/projects/p/tsconfig.json", "{}"),
                    (FILE_NAME, "someV"),
                    ("/home/projects/p/export.ts", "export const someValue = 1;"),
                    ("/home/projects/synthetic.ts", "export const x = 1;"),
                ],
            );
            let params = format!(
                r#""openProjects":["/home/projects/p/tsconfig.json"],"prepareAutoImports":"{FILE_NAME}",
                "createPrograms":[{{"rootFiles":["/home/projects/synthetic.ts"],"compilerOptions":{{"noLib":true}}}}]"#
            );
            let (response, expected_id) = if operation == "create" {
                (lsp.create(&format!("{{{params}}}")).unwrap(), 1)
            } else {
                let base = id(&lsp.create("{}").unwrap());
                let file_system = if operation == "snapshot filesystem" {
                    format!(r#","fileSystem":{}"#, snapshot_fs(base, None))
                } else {
                    String::new()
                };
                (lsp.update(base, &format!("{{{params}{file_system}}}")).unwrap(), base + 1)
            };
            assert_eq!(id(&response), expected_id, "{operation}");
            let Value::Array(created) = get(&response, "operation.createdPrograms") else {
                panic!("{response:?}")
            };
            assert_eq!(created.len(), 1, "{operation}");
            let snapshot = &lsp.snapshot(id(&response)).snapshot;
            let project = snapshot.get_default_project(&file_uri(FILE_NAME)).unwrap();
            assert!(
                snapshot.auto_import_registry().unwrap().is_prepared_for_importing_file(
                    FILE_NAME,
                    &ProjectID(project.id().0),
                    snapshot.user_preferences()
                ),
                "{operation}"
            );
        }
    });
}

// TestSnapshotFileSystemRejectsUnpreparedAutoImports
#[test]
fn snapshot_file_system_rejects_unprepared_auto_imports() {
    tsrs_compiler::with_session(|db| {
        let lsp = Lsp::new(db, &[]);
        let base = id(&lsp.create("{}").unwrap());
        let err = lsp
            .update(
                base,
                &format!(
                    r#"{{"prepareAutoImports":"/missing.ts","fileSystem":{}}}"#,
                    snapshot_fs(base, None)
                ),
            )
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ClientError, "{err}");
        assert!(err.to_string().contains("could not prepare auto-imports"), "{err}");
        // Go: `len(session.snapshots) == 1`; the rejected clone would have been the next snapshot.
        assert!(lsp.session.snapshot_data(base + 1).is_err());
        assert_single_reference(&lsp, base);
    });
}

// TestCompletionWithSymbolsAndExistingImportDoesNotDeadlock. `includeSymbol` pins completion to the program's API
// checker; ranking the auto-import of `someValue` consults that checker for the existing import of the same module,
// which used to take it a second time. Go reports a deadlock from its synctest bubble; here the request runs on its own
// thread, and the long bound only keeps a regression from hanging the test.
#[test]
fn completion_with_symbols_and_existing_import_does_not_deadlock() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/src/index.ts";
        const CONTENT: &str = "import { otherValue } from \"./export\";\nsomeV";
        let lsp = Arc::new(Lsp::new(
            db,
            &[
                (
                    "/home/projects/p/tsconfig.json",
                    r#"{ "compilerOptions": { "module": "esnext", "target": "esnext" } }"#,
                ),
                (
                    "/home/projects/p/src/export.ts",
                    "export const otherValue = 0; export const someValue = 1;",
                ),
                (FILE_NAME, CONTENT),
            ],
        ));
        lsp.project_session.configure(&UserPreferences {
            include_completions_for_module_exports: Tristate::True,
            include_completions_for_import_statements: Tristate::True,
            ..UserPreferences::default()
        });

        let snapshot = id(&lsp
            .create(&format!(
                r#"{{"openFiles":["{FILE_NAME}"],"prepareAutoImports":"{FILE_NAME}"}}"#
            ))
            .unwrap());
        let project = lsp
            .call(
                "getDefaultProjectForFile",
                &format!(r#"{{"snapshot":{snapshot},"file":"{FILE_NAME}"}}"#),
            )
            .unwrap();
        let Value::Number(handle) = get(&project, "handle") else {
            panic!("file should resolve to a default project: {project:?}")
        };
        let params = format!(
            r#"{{"snapshot":{snapshot},"project":{handle},"file":"{FILE_NAME}","position":{},"includeSymbol":true}}"#,
            CONTENT.len()
        );

        let (done_tx, done) = mpsc::channel();
        let request = Arc::clone(&lsp);
        db.workers
            .spawn("completion", move || {
                let _ = done_tx.send(request.call("getCompletionsAtPosition", &params));
            })
            .unwrap();
        let completions = done
            .recv_timeout(Duration::from_secs(60))
            .expect("completion request deadlocked while examining an existing import")
            .unwrap();
        let Value::Array(entries) = get(&completions, "entries") else {
            panic!("expected a completion list: {completions:?}")
        };
        assert!(
            entries
                .iter()
                .any(|entry| get(entry, "name") == &Value::String("someValue".to_string())),
            "expected auto-import completion for someValue"
        );
    });
}
