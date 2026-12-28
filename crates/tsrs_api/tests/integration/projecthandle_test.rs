// Port of tsc/internal/api/projecthandle_test.go.

use crate::common::*;

// projecthandle_test.go: TestProjectHandles. Go decodes `project` as a uint64 handle; strings are decode errors.
#[test]
fn project_handles() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("projecthandles");
        let s = server(db, &dir.dir(), false);
        let snapshot = num_of(get(&call(&s, "createSnapshot", "{}"), "snapshot"));
        let e = call_err(
            &s,
            "getSourceFileNames",
            &format!(r#"{{"snapshot":{snapshot},"project":42}}"#),
        );
        assert_eq!(e, "api: client error: project 42 not found");

        for value in [r##""#42""##, r#""/full/tsconfig.json""#] {
            let e = call_err(
                &s,
                "getSourceFileNames",
                &format!(r#"{{"snapshot":{snapshot},"project":{value}}}"#),
            );
            assert!(e.starts_with("api: invalid request:"), "{value}: {e}");
        }
    });
}

// projecthandle_test.go: TestProjectHandlesAreScopedToSnapshots
#[test]
fn project_handles_are_scoped_to_snapshots() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("projecthandlescope");
        let index = dir.write("index.ts", "export const x = 1;");
        let s = server(db, &dir.dir(), false);
        let params = format!(
            r#"{{"createPrograms":[{{"rootFiles":[{}],"compilerOptions":{{"noLib":true}}}}]}}"#,
            quote(&index)
        );
        let first = call(&s, "createSnapshot", &params);
        let second = call(&s, "createSnapshot", &params);
        assert_eq!(get(&first, "projects.0.id"), get(&second, "projects.0.id"));
        assert_ne!(
            num_of(get(&first, "projects.0.handle")),
            num_of(get(&second, "projects.0.handle"))
        );

        let names = |snapshot: &tsrs_core::json::Value, project: &tsrs_core::json::Value| {
            format!(r#"{{"snapshot":{},"project":{}}}"#, num_of(snapshot), num_of(project))
        };
        for response in [&first, &second] {
            call(
                &s,
                "getSourceFileNames",
                &names(get(response, "snapshot"), get(response, "projects.0.handle")),
            );
        }
        let e = call_err(
            &s,
            "getSourceFileNames",
            &names(get(&second, "snapshot"), get(&first, "projects.0.handle")),
        );
        assert!(e.contains("not found"), "{e}");
    });
}
