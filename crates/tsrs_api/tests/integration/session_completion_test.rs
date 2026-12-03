// The two tests of tsc/internal/api/session_completion_test.go that cover snapshot filesystems: preparing
// auto-imports while creating programs takes one snapshot clone, and an unprepared file rejects the update.

use tsrs_api::handler::ErrorKind;
use tsrs_core::json::Value;
use tsrs_ls::autoimport::ProjectID;

use crate::session_snapshot_filesystem_test::{
    Lsp, assert_single_reference, file_uri, get, id, snapshot_fs,
};

// TestSnapshotCreatesProgramsAndPreparesAutoImportsInOneClone
#[test]
fn snapshot_creates_programs_and_prepares_auto_imports_in_one_clone() {
    const FILE_NAME: &str = "/home/projects/p/index.ts";
    for operation in ["create", "update", "snapshot filesystem"] {
        let lsp = Lsp::new(&[
            ("/home/projects/p/tsconfig.json", "{}"),
            (FILE_NAME, "someV"),
            ("/home/projects/p/export.ts", "export const someValue = 1;"),
            ("/home/projects/synthetic.ts", "export const x = 1;"),
        ]);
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
}

// TestSnapshotFileSystemRejectsUnpreparedAutoImports
#[test]
fn snapshot_file_system_rejects_unprepared_auto_imports() {
    let lsp = Lsp::new(&[]);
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
}
