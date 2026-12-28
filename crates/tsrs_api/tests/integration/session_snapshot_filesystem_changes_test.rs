// Port of tsc/internal/api/session_snapshot_filesystem_changes_test.go: the change summary a snapshot filesystem
// produces relative to the snapshot it updates, seen through file contents, program reuse and auto-imports.

use tsrs_core::json::{self, Value};
use tsrs_project::ProgramUpdateKind;
use tsrs_vfs::FS;

use crate::session_snapshot_filesystem_test::{Lsp, assert_single_reference, get, id, snapshot_fs};

fn snapshot_change(snapshot: u64, rest: &str) -> String {
    format!(r#"{{"fileSystem":{}{rest}}}"#, snapshot_fs(snapshot, None))
}

// TestSnapshotFileSystemRemovesExplicitTombstoneDescendants
#[test]
fn snapshot_file_system_removes_explicit_tombstone_descendants() {
    tsrs_compiler::with_session(|db| {
        for kind in ["layer", "full"] {
            let lsp = Lsp::new(db, &[]);
            let source = id(&lsp
                .create(r#"{"fileSystem":{"kind":"layer","files":{},"removedPaths":["/removed"]}}"#)
                .unwrap());
            let target = id(&lsp
            .create(&format!(
                r#"{{"openProjects":["/tsconfig.json"],"fileSystem":{{"kind":"{kind}","files":{{
                    "/tsconfig.json":"{{\"compilerOptions\":{{\"noLib\":true}},\"include\":[\"**/*.ts\"]}}",
                    "/index.ts":"export {{}};",
                    "/removed/keep.ts":"export const keep = true;",
                    "/removed/nested/keep.ts":"export const nested = true;"
                }},"removedPaths":["/removed"]}}}}"#
            ))
            .unwrap());
            let target_program = lsp.program(target, "/tsconfig.json");
            assert!(target_program.get_source_file("/removed/keep.ts").is_some(), "{kind}");
            let itself = id(&lsp
                .update(target, &snapshot_change(target, r#","ensurePrograms":true"#))
                .unwrap());
            assert!(
                std::sync::Arc::ptr_eq(&lsp.program(itself, "/tsconfig.json"), &target_program),
                "{kind}"
            );

            let rebased = id(&lsp
                .update(target, &snapshot_change(source, r#","ensurePrograms":true"#))
                .unwrap());
            let snapshot = lsp.snapshot(rebased);
            let program = lsp.program(rebased, "/tsconfig.json");
            for file_name in ["/removed/keep.ts", "/removed/nested/keep.ts"] {
                assert!(
                    !snapshot.snapshot.file_system().file_exists(file_name),
                    "{kind} {file_name}"
                );
                assert!(snapshot.snapshot.get_file(file_name).is_none(), "{kind} {file_name}");
                assert!(program.get_source_file(file_name).is_none(), "{kind} {file_name}");
                assert!(target_program.get_source_file(file_name).is_some(), "{kind} {file_name}");
            }
        }
    });
}

// TestSnapshotFullFileSystemRemovesUnlistedFiles
#[test]
fn snapshot_full_file_system_removes_unlisted_files() {
    tsrs_compiler::with_session(|db| {
        const TSCONFIG: &str =
            r#"{\"compilerOptions\":{\"noLib\":true},\"files\":[\"index.ts\",\"hidden.ts\"]}"#;
        let lsp = Lsp::new(db, &[]);
        let source = id(&lsp
        .create(&format!(
            r#"{{"fileSystem":{{"kind":"full","files":{{"/tsconfig.json":"{TSCONFIG}","/index.ts":"export {{}};"}}}}}}"#
        ))
        .unwrap());
        let target = id(&lsp
            .create(&format!(
                r#"{{"openProjects":["/tsconfig.json"],"fileSystem":{{"kind":"full","files":{{
                "/tsconfig.json":"{TSCONFIG}",
                "/index.ts":"export {{}};",
                "/hidden.ts":"export const hidden = true;"
            }},"directories":{{"/":{{"files":["index.ts","tsconfig.json"]}}}}}}}}"#
            ))
            .unwrap());
        assert!(lsp.snapshot(target).snapshot.get_file("/hidden.ts").is_some());
        let rebased =
            id(&lsp.update(target, &snapshot_change(source, r#","ensurePrograms":true"#)).unwrap());
        let snapshot = lsp.snapshot(rebased);
        assert!(!snapshot.snapshot.file_system().file_exists("/hidden.ts"));
        assert!(snapshot.snapshot.get_file("/hidden.ts").is_none());
        assert!(lsp.program(rebased, "/tsconfig.json").get_source_file("/hidden.ts").is_none());
    });
}

// TestSnapshotFileSystemComparesTargetSnapshotContents
#[test]
fn snapshot_file_system_compares_target_snapshot_contents() {
    tsrs_compiler::with_session(|db| {
        const OLD_TEXT: &str = "export const value = 1;";
        const NEW_TEXT: &str = "export const value = 2;";
        for editor in [false, true] {
            for layered_target in [false, true] {
                let name = format!("editor={editor}/layer={layered_target}");
                let lsp = Lsp::new(
                    db,
                    &[
                        (
                            "/tsconfig.json",
                            r#"{"compilerOptions":{"noLib":true},"files":["index.ts"]}"#,
                        ),
                        ("/index.ts", OLD_TEXT),
                    ],
                );
                let mut expected = NEW_TEXT;
                if editor {
                    expected = OLD_TEXT;
                    lsp.did_open(db, "/index.ts", NEW_TEXT);
                }
                let mut target =
                    id(&lsp.current(r#"{"changes":{"openProjects":["/tsconfig.json"]}}"#).unwrap());
                if layered_target {
                    target = id(&lsp
                        .update(target, r#"{"fileSystem":{"kind":"layer"},"ensurePrograms":true}"#)
                        .unwrap());
                }
                let target_program = lsp.program(target, "/tsconfig.json");
                assert_ne!(
                    target_program.get_source_file("/index.ts").unwrap().text(),
                    expected,
                    "{name}"
                );
                if !editor {
                    lsp.host.write_file("/index.ts", NEW_TEXT).unwrap();
                }
                let source = id(&lsp
                .create(&format!(
                    r#"{{"fileSystem":{{"kind":"layer","files":{{"/index.ts":"{expected}"}}}}}}"#
                ))
                .unwrap());
                let rebased = id(&lsp
                    .update(target, &snapshot_change(source, r#","ensurePrograms":true"#))
                    .unwrap());
                assert_eq!(lsp.read(rebased, "/index.ts").as_deref(), Some(expected), "{name}");
                let project = lsp.project(rebased, "/tsconfig.json");
                assert_eq!(
                    project.get_program().unwrap().get_source_file("/index.ts").unwrap().text(),
                    expected,
                    "{name}"
                );
                assert_eq!(project.program_update_kind, ProgramUpdateKind::Cloned, "{name}");
            }
        }
    });
}

// TestSnapshotFileSystemUnchangedListingPreservesIncrementalState
#[test]
fn snapshot_file_system_unchanged_listing_preserves_incremental_state() {
    tsrs_compiler::with_session(|db| {
        const DIRECTORIES: &str = r#"{"/":{"files":["index.ts","tsconfig.json"]}}"#;
        let lsp = Lsp::new(db, &[]);
        let target = id(&lsp
        .create(&format!(
            r#"{{"openProjects":["/tsconfig.json"],"fileSystem":{{"kind":"full","files":{{
                "/tsconfig.json":"{{\"compilerOptions\":{{\"noLib\":true}},\"files\":[\"index.ts\",\"hidden.ts\"]}}",
                "/index.ts":"export const value = 1;",
                "/hidden.ts":"export const hidden = true;"
            }},"directories":{DIRECTORIES}}}}}"#
        ))
        .unwrap());
        let target_program = lsp.program(target, "/tsconfig.json");
        let source = id(&lsp
        .create(&format!(
            r#"{{"fileSystem":{{"kind":"layer","files":{{"/index.ts":"export const value = 2;"}},"directories":{DIRECTORIES}}}}}"#
        ))
        .unwrap());
        let rebased =
            id(&lsp.update(target, &snapshot_change(source, r#","ensurePrograms":true"#)).unwrap());
        let project = lsp.project(rebased, "/tsconfig.json");
        assert_eq!(project.program_update_kind, ProgramUpdateKind::Cloned);
        let program = project.get_program().unwrap();
        assert_eq!(program.get_source_file("/index.ts").unwrap().text(), "export const value = 2;");
        assert_eq!(
            program.get_source_file("/hidden.ts"),
            target_program.get_source_file("/hidden.ts")
        );
    });
}

// TestSnapshotFileSystemGeneratedFilesAreRelativeToTarget
#[test]
fn snapshot_file_system_generated_files_are_relative_to_target() {
    tsrs_compiler::with_session(|db| {
        const COUNT: usize = 200;
        for target_has_generated_files in [false, true] {
            let name = format!("targetHasGeneratedFiles={target_has_generated_files}");
            let lsp = Lsp::new(
                db,
                &[
                    ("/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"include":["*.ts"]}"#),
                    ("/index.ts", "export const value = 1;"),
                    (
                        "/other/tsconfig.json",
                        r#"{"compilerOptions":{"noLib":true},"files":["index.ts"]}"#,
                    ),
                    ("/other/index.ts", "export {};"),
                ],
            );
            lsp.did_open(db, "/index.ts", "export const value = 1;");
            let base = id(&lsp
                .current(
                    r#"{"changes":{"openProjects":["/tsconfig.json","/other/tsconfig.json"]}}"#,
                )
                .unwrap());
            let files: Vec<String> = (0..COUNT)
                .map(|i| format!(r#""/file{i}.ngtypecheck.ts":"export {{}};""#))
                .collect();
            let layer = format!(r#"{{"kind":"layer","files":{{{}}}}}"#, files.join(","));
            let layer_change = format!(r#"{{"fileSystem":{layer},"ensurePrograms":true}}"#);
            let source = id(&lsp.update(base, &layer_change).unwrap());
            lsp.did_change(db, "/index.ts", 2, "export const value = 2;");
            let mut target = id(&lsp.current("{}").unwrap());
            if target_has_generated_files {
                target = id(&lsp.update(target, &layer_change).unwrap());
            }
            let unrelated = lsp.program(target, "/other/tsconfig.json");
            let rebased = lsp
            .update(
                target,
                &format!(
                    r#"{{"fileSystem":{},"ensurePrograms":true}}"#,
                    snapshot_fs(
                        source,
                        Some(r#"{"kind":"layer","files":{"/index.ts":"export const value = 3;"}}"#)
                    )
                ),
            )
            .unwrap();
            let project = lsp.project(id(&rebased), "/tsconfig.json");
            let expected_kind = if target_has_generated_files {
                ProgramUpdateKind::Cloned
            } else {
                ProgramUpdateKind::NewFiles
            };
            assert_eq!(project.program_update_kind, expected_kind, "{name}");
            let program = project.get_program().unwrap();
            assert_eq!(program.source_files().len(), COUNT + 1, "{name}");
            assert_eq!(
                program.get_source_file("/index.ts").unwrap().text(),
                "export const value = 3;",
                "{name}"
            );
            assert!(
                std::sync::Arc::ptr_eq(
                    &lsp.program(id(&rebased), "/other/tsconfig.json"),
                    &unrelated
                ),
                "{name}"
            );
            assert_eq!(
                get(&rebased, "changes"),
                &json::unmarshal(
                    r#"{"changedProjects":{"/tsconfig.json":{"changedFiles":["/index.ts"]}}}"#
                )
                .unwrap(),
                "{name}"
            );
        }
    });
}

// TestSnapshotFileSystemPreservesFullInvalidation
#[test]
fn snapshot_file_system_preserves_full_invalidation() {
    tsrs_compiler::with_session(|db| {
        const CHANGES: &str = r#""fileNotifications":{"invalidateAll":true},"ensurePrograms":true"#;
        let lsp = Lsp::new(db, &[("/index.ts", "export const value = 1;")]);
        let base = id(&lsp
        .create(
            r#"{"createPrograms":[{"rootFiles":["/index.ts"],"compilerOptions":{"noLib":true}}]}"#,
        )
        .unwrap());
        let target = id(&lsp.call("updateSnapshot", &format!(r#"{{"snapshot":{base}}}"#)).unwrap());
        lsp.host.write_file("/index.ts", "export const value = 2;").unwrap();
        let program_text = |response: &Value| {
            let handle = match get(response, "projects.0.handle") {
                Value::Number(n) => tsrs_project::Handle(*n as u64),
                other => panic!("not a project handle: {other:?}"),
            };
            let program = lsp.snapshot(id(response)).get_program(handle).unwrap();
            program.get_source_file("/index.ts").unwrap().text()
        };
        let updated = lsp.update(base, &format!("{{{CHANGES}}}")).unwrap();
        assert_eq!(program_text(&updated), "export const value = 2;");
        for target_id in [base, target] {
            let rebased =
                lsp.update(target_id, &snapshot_change(base, &format!(",{CHANGES}"))).unwrap();
            assert_eq!(program_text(&rebased), "export const value = 2;", "target {target_id}");
        }
    });
}

// TestSnapshotFileSystemRefreshesDependencyAutoImports
#[test]
fn snapshot_file_system_refreshes_dependency_auto_imports() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/project/index.ts";
        const DEPENDENCY: &str = "/home/project/node_modules/my-pkg/index.d.ts";
        let lsp = Lsp::new(
            db,
            &[
                ("/home/project/tsconfig.json", r#"{ "compilerOptions": { "noLib": true } }"#),
                (FILE_NAME, "package"),
                ("/home/project/package.json", r#"{"dependencies":{"my-pkg":"1.0.0"}}"#),
                (
                    "/home/project/node_modules/my-pkg/package.json",
                    r#"{"name":"my-pkg","version":"1.0.0","types":"index.d.ts"}"#,
                ),
                (DEPENDENCY, "export declare const packageOld: number;"),
            ],
        );
        let target = id(&lsp
        .create(&format!(
            r#"{{"openProjects":["/home/project/tsconfig.json"],"prepareAutoImports":"{FILE_NAME}"}}"#
        ))
        .unwrap());
        let completion_names = |snapshot: u64| -> Vec<String> {
            let project = lsp
                .call(
                    "getDefaultProjectForFile",
                    &format!(r#"{{"snapshot":{snapshot},"file":"{FILE_NAME}"}}"#),
                )
                .unwrap();
            let Value::Number(project) = get(&project, "handle") else { panic!("{project:?}") };
            let completions = lsp
            .call(
                "getCompletionsAtPosition",
                &format!(
                    r#"{{"snapshot":{snapshot},"project":{project},"file":"{FILE_NAME}","position":7,"includeSymbol":true}}"#
                ),
            )
            .unwrap();
            let Value::Array(entries) = get(&completions, "entries") else {
                panic!("{completions:?}")
            };
            entries
                .iter()
                .map(|entry| match get(entry, "name") {
                    Value::String(name) => name.clone(),
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        assert!(completion_names(target).iter().any(|name| name == "packageOld"));
        let source = id(&lsp
        .update(
            target,
            &format!(
                r#"{{"fileSystem":{{"kind":"layer","files":{{"{DEPENDENCY}":"export declare const packageNew: number;"}}}},"prepareAutoImports":"{FILE_NAME}"}}"#
            ),
        )
        .unwrap());
        assert!(completion_names(source).iter().any(|name| name == "packageNew"));
        let rebased = id(&lsp
            .update(
                target,
                &snapshot_change(source, &format!(r#","prepareAutoImports":"{FILE_NAME}""#)),
            )
            .unwrap());
        let names = completion_names(rebased);
        assert!(names.iter().any(|name| name == "packageNew"), "{names:?}");
        assert!(!names.iter().any(|name| name == "packageOld"), "{names:?}");
    });
}

/// The parts of two snapshot responses Go compares: projects (handles aside: projects created independently
/// have distinct lifetime handles), changes and operation.
fn program_state(response: &Value) -> (Value, Option<Value>, Option<Value>) {
    let Value::Object(response) = response else { panic!("{response:?}") };
    let mut projects = response.get("projects").cloned().unwrap_or(Value::Null);
    if let Value::Array(projects) = &mut projects {
        for project in projects {
            if let Value::Object(project) = project {
                project.shift_remove("handle");
            }
        }
    }
    (projects, response.get("changes").cloned(), response.get("operation").cloned())
}

// TestSelfSnapshotFileSystemMatchesUpdateProgramState
#[test]
fn self_snapshot_file_system_matches_update_program_state() {
    tsrs_compiler::with_session(|db| {
        const CREATE: &str =
            r#""createPrograms":[{"rootFiles":["/index.ts"],"compilerOptions":{"noLib":true}}]"#;
        for base_kind in ["host", "layer", "full"] {
            let lsp = Lsp::new(
                db,
                &[
                    ("/index.ts", "export const value = 1;"),
                    ("/other.ts", "export const other = true;"),
                ],
            );
            let params = if base_kind == "host" {
                format!("{{{CREATE}}}")
            } else {
                format!(
                    r#"{{{CREATE},"fileSystem":{{"kind":"{base_kind}","files":{{
                    "/index.ts":"export const value = 1;",
                    "/other.ts":"export const other = true;",
                    "/masked/keep.ts":"export const keep = true;"
                }},"directories":{{"/":{{"files":["index.ts","other.ts"],"directories":["masked"]}}}},
                "symlinks":{{"/alias.ts":{{"target":"/index.ts"}}}},"removedPaths":["/masked"]}}}}"#
                )
            };
            let base_response = lsp.create(&params).unwrap();
            let base = id(&base_response);
            let program_id =
                json::marshal(get(&base_response, "operation.createdPrograms.0")).unwrap();
            let ensure = r#""ensurePrograms":true"#;
            let create_and_open = r#""createPrograms":[{"rootFiles":["/other.ts"],"compilerOptions":{"noLib":true}}],"openFiles":["/index.ts"]"#;
            let reconfigure = format!(
                r#""reconfigurePrograms":[{{"id":{program_id},"rootFiles":["/other.ts"],"compilerOptions":{{"noLib":true,"strict":true}}}}]"#
            );
            let remove = format!(r#""removePrograms":[{program_id}]"#);
            let cases: [(&str, Option<&str>, &str); 8] = [
                ("no changes", None, ""),
                (
                    "dirty program",
                    Some(r#"{"kind":"layer","files":{"/index.ts":"export const value = 2;"}}"#),
                    "",
                ),
                (
                    "ensured program",
                    Some(r#"{"kind":"layer","files":{"/index.ts":"export const value = 2;"}}"#),
                    ensure,
                ),
                (
                    "total replacement",
                    Some(r#"{"kind":"full","files":{"/index.ts":"export const value = 3;"}}"#),
                    ensure,
                ),
                (
                    "listing and symlink",
                    Some(
                        r#"{"kind":"layer","files":{},"directories":{"/":{"files":["index.ts"]}},"symlinks":{"/alias.ts":{"target":"/other.ts"}}}"#,
                    ),
                    "",
                ),
                ("create and open", None, create_and_open),
                ("reconfigure", None, &reconfigure),
                ("remove", None, &remove),
            ];
            for (name, file_system, rest) in cases {
                let name = format!("{base_kind}: {name}");
                let join = |file_system: Option<&str>| {
                    let mut members: Vec<String> = Vec::new();
                    if !rest.is_empty() {
                        members.push(rest.to_string());
                    }
                    if let Some(file_system) = file_system {
                        members.push(format!(r#""fileSystem":{file_system}"#));
                    }
                    format!("{{{}}}", members.join(","))
                };
                let updated = lsp.update(base, &join(file_system)).unwrap();
                let rebased =
                    lsp.update(base, &join(Some(&snapshot_fs(base, file_system)))).unwrap();
                assert_eq!(program_state(&rebased), program_state(&updated), "{name}");
            }
            assert_single_reference(&lsp, base);
        }
    });
}
