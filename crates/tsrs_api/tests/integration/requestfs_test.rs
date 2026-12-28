// Ports of tsc/internal/api/session_requestfilesystem_test.go scenarios through the wire.
use crate::common::*;
use tsrs_core::json::{self, Value};

fn num(v: &Value) -> u64 {
    match v {
        Value::Number(n) => *n as u64,
        _ => panic!("{v:?}"),
    }
}

fn files_json(entries: &[(&str, &str)]) -> String {
    let parts: Vec<String> =
        entries.iter().map(|(k, v)| format!("{}:{}", quote(k), quote(v))).collect();
    format!("{{{}}}", parts.join(","))
}

#[test]
fn create_snapshot_uses_full_file_system_and_layers() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("rfs-full");
        let host = dir.write("host.ts", "export const host = 1;");
        let cfg = dir.path("tsconfig.json");
        let index = dir.path("src/index.ts");
        let other = dir.path("src/other.ts");
        let s = session(db, &dir.dir(), false);
        let r = call(
            &s,
            "createSnapshot",
            &format!(
                "{{\"openProjects\":[{}],\"fileSystem\":{{\"kind\":\"full\",\"files\":{}}}}}",
                quote(&cfg),
                files_json(&[
                    (
                        &cfg,
                        r#"{ "compilerOptions": { "noLib": true, "noEmit": true }, "files": ["src/index.ts"] }"#
                    ),
                    (&index, "export const value: number = \"memory\";"),
                    (&other, "export const other = true;")
                ])
            ),
        );
        let snap = num(get(&r, "snapshot"));
        assert_eq!(str_of(get(&r, "projects.0.configFileName")), cfg);
        let project = num(get(&r, "projects.0.handle"));
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");
        assert_eq!(
            call(&s, "getSourceFileNames", &format!("{{{sp}}}")),
            Value::Array(vec![Value::String(index)])
        );
        let d = call(&s, "getSemanticDiagnostics", &format!("{{{sp}}}"));
        assert_eq!(get(&d, "0.code"), &Value::Number(2322.0));
        // The full filesystem is total: host files are invisible.
        assert_eq!(
            call(
                &s,
                "getDefaultProjectForFile",
                &format!("{{\"snapshot\":{snap},\"file\":{}}}", quote(&host))
            ),
            Value::Null
        );
        // Carrying the same filesystem forward without changes keeps the program (incremental state).
        let u = call(&s, "updateSnapshot", &format!("{{\"snapshot\":{snap}}}"));
        assert_eq!(get(&u, "projects"), &Value::Array(vec![]));
    });
}

#[test]
fn full_file_system_is_total_and_layer_retains_base() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("rfs-total");
        dir.write("host.ts", "export const host = 1;");
        let cfg = dir.path("tsconfig.json");
        let index = dir.path("src/index.ts");
        let other = dir.path("src/other.ts");
        let s = session(db, &dir.dir(), false);
        let base = call(&s, "createSnapshot", "{}");
        let r = call(
            &s,
            "updateSnapshot",
            &format!(
                "{{\"snapshot\":{},\"changes\":{{\"openProjects\":[{}],\"fileSystem\":{{\"kind\":\"full\",\"files\":{}}}}}}}",
                num(get(&base, "snapshot")),
                quote(&cfg),
                files_json(&[
                    (
                        &cfg,
                        r#"{ "compilerOptions": { "noLib": true, "noEmit": true }, "include": ["**/*.ts"] }"#
                    ),
                    (&index, "export const value = 1;"),
                    (&other, "export const other = 2;")
                ])
            ),
        );
        let snap = num(get(&r, "snapshot"));
        let project = num(get(&r, "projects.0.handle"));
        let names = call(
            &s,
            "getSourceFileNames",
            &format!("{{\"snapshot\":{snap},\"project\":{project}}}"),
        );
        let names = json::marshal(&names).unwrap();
        assert!(names.contains("src/index.ts") && names.contains("src/other.ts"), "{names}");
        assert!(!names.contains("host.ts"), "full filesystem must hide host files: {names}");

        // A layer overrides one file and keeps the rest of the full filesystem.
        let r2 = call(
            &s,
            "updateSnapshot",
            &format!(
                "{{\"snapshot\":{snap},\"changes\":{{\"ensurePrograms\":true,\"fileSystem\":{{\"kind\":\"layer\",\"files\":{}}}}}}}",
                files_json(&[(&index, "export const value: string = 3;")])
            ),
        );
        let snap2 = num(get(&r2, "snapshot"));
        let sp2 = format!("\"snapshot\":{snap2},\"project\":{project}");
        let d = call(&s, "getSemanticDiagnostics", &format!("{{{sp2}}}"));
        assert_eq!(get(&d, "0.code"), &Value::Number(2322.0), "{}", json::marshal(&d).unwrap());
        let names2 = json::marshal(&call(&s, "getSourceFileNames", &format!("{{{sp2}}}"))).unwrap();
        assert_eq!(names, names2);
        // Old snapshot still sees the original content.
        assert_eq!(
            call(
                &s,
                "getSemanticDiagnostics",
                &format!("{{\"snapshot\":{snap},\"project\":{project}}}")
            ),
            Value::Array(vec![])
        );
    });
}

#[test]
fn layer_over_host_overrides_and_removes() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("rfs-layer");
        let cfg = dir.write(
            "tsconfig.json",
            r#"{ "compilerOptions": { "strict": true, "noEmit": true }, "include": ["*.ts"] }"#,
        );
        let a = dir.write("a.ts", "export const a: number = 1;");
        let b = dir.write("b.ts", "export const b: number = 'bad';");
        let s = session(db, &dir.dir(), false);
        let r = call(
            &s,
            "createSnapshot",
            &format!(
                "{{\"openProjects\":[{}],\"fileSystem\":{{\"kind\":\"layer\",\"files\":{},\"removedPaths\":[{}]}}}}",
                quote(&cfg),
                files_json(&[(&a, "export const a: number = 'layered';")]),
                quote(&b)
            ),
        );
        let snap = num(get(&r, "snapshot"));
        let project = num(get(&r, "projects.0.handle"));
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");
        let names = json::marshal(&call(&s, "getSourceFileNames", &format!("{{{sp}}}"))).unwrap();
        assert!(names.contains("a.ts") && !names.contains("b.ts"), "{names}");
        let d = call(&s, "getSemanticDiagnostics", &format!("{{{sp}}}"));
        assert_eq!(str_of(get(&d, "0.fileName")), a);
        // Disk content unchanged.
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "export const a: number = 1;");
    });
}

#[test]
fn emit_from_layer_over_full_file_system_returns_contents() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("rfs-emit");
        let cfg = dir.path("tsconfig.json");
        let main = dir.path("src/main.ts");
        let out = dir.path("out");
        let s = session(db, &dir.dir(), false);
        let base = call(
            &s,
            "createSnapshot",
            &format!(
                "{{\"openProjects\":[{}],\"fileSystem\":{{\"kind\":\"full\",\"files\":{}}}}}",
                quote(&cfg),
                files_json(&[
                    (
                        &cfg,
                        &format!(
                            "{{ \"compilerOptions\": {{ \"noLib\": true, \"outDir\": {} }}, \"files\": [\"src/main.ts\"] }}",
                            quote(&out)
                        )
                    ),
                    (&main, "export const value: number = 1;")
                ])
            ),
        );
        let base_snap = num(get(&base, "snapshot"));
        let project = num(get(&base, "projects.0.handle"));
        let layered = call(
            &s,
            "updateSnapshot",
            &format!(
                "{{\"snapshot\":{base_snap},\"changes\":{{\"fileSystem\":{{\"kind\":\"layer\",\"files\":{{}}}}}}}}"
            ),
        );
        assert_eq!(get(&layered, "projects"), &Value::Array(vec![]));
        let lsnap = num(get(&layered, "snapshot"));
        let emit =
            |snap: u64| call(&s, "emit", &format!("{{\"snapshot\":{snap},\"project\":{project}}}"));
        let e = emit(lsnap);
        assert_eq!(
            get(&e, "emittedFiles"),
            &Value::Array(vec![Value::String(dir.path("out/src/main.js"))])
        );
        assert_eq!(
            get(&e, "emittedFilesContents"),
            &Value::Array(vec![Value::String("export const value = 1;\n".into())])
        );
        assert!(
            !std::path::Path::new(&dir.path("out/src/main.js")).exists(),
            "full filesystem emit must not write to disk"
        );
        call(&s, "release", &format!("{{\"snapshot\":{base_snap}}}"));
        assert_eq!(emit(lsnap), e);
    });
}

#[test]
fn request_file_system_errors_are_client_errors() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("rfs-err");
        let s = session(db, &dir.dir(), false);
        let e = call_err(&s, "createSnapshot", r#"{"fileSystem":{"kind":"partial","files":{}}}"#);
        assert!(e.starts_with("api: client error: unknown request filesystem kind"), "{e}");
        let e = call_err(
            &s,
            "createSnapshot",
            r#"{"fileSystem":{"kind":"full","files":{"/a.ts":"x","/A.ts/../a.ts":"y"}}}"#,
        );
        assert!(e.contains("duplicate request filesystem file path"), "{e}");
    });
}

/// Go `ExpandFileChanges`: a host change notified for `real/a.ts` also invalidates its request-symlink alias
/// `lnk/a.ts`, which is what the program contains.
#[test]
fn file_notifications_expand_to_request_symlink_aliases() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("rfs-alias");
        let real = dir.write("real/a.ts", "export const a: number = 1;\n");
        let cfg = dir.write(
            "tsconfig.json",
            r#"{ "compilerOptions": { "strict": true, "noEmit": true }, "files": ["lnk/a.ts"] }"#,
        );
        let s = session(db, &dir.dir(), false);
        let r = call(
            &s,
            "createSnapshot",
            &format!(
                "{{\"openProjects\":[{}],\"fileSystem\":{{\"kind\":\"layer\",\"files\":{{}},\"symlinks\":{{{}:{{\"target\":\"real\"}}}}}}}}",
                quote(&cfg),
                quote(&dir.path("lnk"))
            ),
        );
        let snap = num(get(&r, "snapshot"));
        let project = num(get(&r, "projects.0.handle"));
        let sp = |snap: u64| format!("\"snapshot\":{snap},\"project\":{project}");
        let names =
            json::marshal(&call(&s, "getSourceFileNames", &format!("{{{}}}", sp(snap)))).unwrap();
        assert!(names.contains("lnk/a.ts"), "{names}");
        assert_eq!(
            call(&s, "getSemanticDiagnostics", &format!("{{{}}}", sp(snap))),
            Value::Array(vec![])
        );

        std::fs::write(&real, "export const a: number = 'changed';\n").unwrap();
        let r2 = call(
            &s,
            "updateSnapshot",
            &format!(
                "{{\"snapshot\":{snap},\"changes\":{{\"ensurePrograms\":true,\"fileNotifications\":{{\"changed\":[{}]}}}}}}",
                quote(&real)
            ),
        );
        let snap2 = num(get(&r2, "snapshot"));
        let d = call(&s, "getSemanticDiagnostics", &format!("{{{}}}", sp(snap2)));
        assert_eq!(
            get(&d, "0.code"),
            &Value::Number(2322.0),
            "alias not invalidated: {}",
            json::marshal(&d).unwrap()
        );
    });
}

// session_requestfilesystem_test.go TestSnapshotFileSystemLayersPreserveIncrementalState, in an LSP-attached session
// as in Go. Go also checks that the restored snapshot has no filesystem override; tsrs gives every API snapshot
// without a request filesystem the host filesystem for callback attribution (`snapshots.rs`), so that flag is not
// comparable, and the program checks below show what it guards: the old layer's contents do not survive.
#[test]
fn snapshot_file_system_layers_preserve_incremental_state() {
    tsrs_compiler::with_session(|db| {
        const OPEN: &str = r#""openProjects":["/a/tsconfig.json","/b/tsconfig.json"]"#;
        const UPDATED_TEXT: &str = "export const value = 2;";
        use crate::session_snapshot_filesystem_test::{Lsp, id, snapshot_fs};
        use tsrs_project::ProgramUpdateKind;

        let files = [
            (
                "/a/tsconfig.json",
                r#"{ "compilerOptions": { "noLib": true }, "include": ["**/*.ts"] }"#,
            ),
            ("/a/index.ts", "export const value = 1;"),
            ("/a/removed/nested.ts", "export const nested = true;"),
            ("/a/removed/deep/file.ts", "export const deep = true;"),
            (
                "/b/tsconfig.json",
                r#"{ "compilerOptions": { "noLib": true }, "files": ["index.ts"] }"#,
            ),
            ("/b/index.ts", "export const unrelated = true;"),
        ];
        for operation in ["update", "snapshot filesystem"] {
            for base_kind in ["host", "full", "layer"] {
                let name = format!("{operation}/{base_kind}");
                let lsp = Lsp::new(db, &files);
                let update = |snapshot: u64, file_system: &str| {
                    let file_system = if operation == "snapshot filesystem" {
                        snapshot_fs(snapshot, Some(file_system))
                    } else {
                        file_system.to_string()
                    };
                    id(&lsp
                        .update(
                            snapshot,
                            &format!(r#"{{"ensurePrograms":true,"fileSystem":{file_system}}}"#),
                        )
                        .unwrap())
                };
                let params = if base_kind == "host" {
                    format!("{{{OPEN}}}")
                } else {
                    format!(
                        r#"{{{OPEN},"fileSystem":{{"kind":"{base_kind}","files":{}}}}}"#,
                        files_json(&files)
                    )
                };
                let base = id(&lsp.create(&params).unwrap());
                let base_program = lsp.program(base, "/a/tsconfig.json");
                let unrelated_program = lsp.program(base, "/b/tsconfig.json");
                let unrelated_file = lsp.snapshot(base).snapshot.get_file("/b/index.ts").unwrap();
                let assert_unrelated_reused = |snapshot: u64| {
                    assert!(
                        std::sync::Arc::ptr_eq(
                            &lsp.program(snapshot, "/b/tsconfig.json"),
                            &unrelated_program
                        ),
                        "{name}"
                    );
                    let file = lsp.snapshot(snapshot).snapshot.get_file("/b/index.ts").unwrap();
                    assert!(std::sync::Arc::ptr_eq(&file, &unrelated_file), "{name}");
                };

                let unchanged = update(
                    base,
                    &format!(r#"{{"kind":"layer","files":{}}}"#, files_json(&[files[1]])),
                );
                assert!(
                    std::sync::Arc::ptr_eq(
                        &lsp.program(unchanged, "/a/tsconfig.json"),
                        &base_program
                    ),
                    "{name}"
                );
                assert_unrelated_reused(unchanged);

                let updated = update(
                    unchanged,
                    &format!(r#"{{"kind":"layer","files":{{"/a/index.ts":"{UPDATED_TEXT}"}}}}"#),
                );
                let updated_project = lsp.project(updated, "/a/tsconfig.json");
                let updated_program = updated_project.get_program().unwrap();
                assert!(!std::sync::Arc::ptr_eq(&updated_program, &base_program), "{name}");
                assert_eq!(
                    updated_project.program_update_kind,
                    ProgramUpdateKind::Cloned,
                    "{name}"
                );
                assert_eq!(
                    updated_program.get_source_file("/a/index.ts").unwrap().text(),
                    UPDATED_TEXT,
                    "{name}"
                );
                assert_unrelated_reused(updated);

                let removed =
                    update(updated, r#"{"kind":"layer","files":{},"removedPaths":["/a/removed"]}"#);
                let removed_program = lsp.program(removed, "/a/tsconfig.json");
                for path in ["/a/removed/nested.ts", "/a/removed/deep/file.ts"] {
                    assert!(removed_program.get_source_file(path).is_none(), "{name} {path}");
                    assert!(
                        lsp.snapshot(removed).snapshot.get_file(path).is_none(),
                        "{name} {path}"
                    );
                    assert!(base_program.get_source_file(path).is_some(), "{name} {path}");
                }
                assert_unrelated_reused(removed);

                // A request without a base snapshot returns to the host, so the old
                // layer's changed contents and directory tombstones must not survive.
                let restored = id(&lsp.create(&format!("{{{OPEN}}}")).unwrap());
                let restored_program = lsp.program(restored, "/a/tsconfig.json");
                assert_eq!(
                    restored_program.get_source_file("/a/index.ts").unwrap().text(),
                    files[1].1,
                    "{name}"
                );
                assert!(
                    restored_program.get_source_file("/a/removed/deep/file.ts").is_some(),
                    "{name}"
                );
            }
        }
    });
}
