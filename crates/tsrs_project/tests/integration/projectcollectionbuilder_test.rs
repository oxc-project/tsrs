use std::sync::Arc;

use tsrs_core::context::Context;
use tsrs_core::tspath::Path;
use tsrs_lsproto as lsproto;

use crate::projecttestutil::setup;
use tsrs_project::dirty::Shared;
use tsrs_project::project::{Kind, Project};
use tsrs_project::session::Session;

fn uri(s: &str) -> lsproto::DocumentUri {
    lsproto::DocumentUri(s.to_string())
}

fn ctx() -> Context {
    Context::background()
}

fn p(s: &str) -> Path {
    Path::from(s)
}

type Files = Vec<(String, String)>;

fn refs(files: &Files) -> Vec<(&str, &str)> {
    files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

fn get(files: &Files, name: &str) -> String {
    files.iter().find(|(k, _)| k == name).unwrap().1.clone()
}

fn set(files: &mut Files, name: &str, content: &str) {
    files.retain(|(k, _)| k != name);
    files.push((name.to_string(), content.to_string()));
}

// projectcollectionbuilder_test.go:859
fn files_for_solution_config_file(
    solution_refs: &[&str],
    compiler_options: &str,
    own_files: &[&str],
) -> Files {
    let mut compiler_options_str = String::new();
    if !compiler_options.is_empty() {
        compiler_options_str =
            format!("\"compilerOptions\": {{\n\t\t\t{compiler_options}\n\t\t}},");
    }
    let own_files_str = own_files.join(",");
    let references: Vec<String> =
        solution_refs.iter().map(|r| format!(r#"{{ "path": "{r}" }}"#)).collect();
    vec![
        (
            "/user/username/projects/myproject/tsconfig.json".to_string(),
            format!(
                "{{\n\t\t\t{}\n\t\t\t\"files\": [{}],\n\t\t\t\"references\": [\n\t\t\t\t{}\n\t\t\t]\n\t\t}}",
                compiler_options_str,
                own_files_str,
                references.join(",")
            ),
        ),
        (
            "/user/username/projects/myproject/tsconfig-src.json".to_string(),
            r#"{
			"compilerOptions": {
				"composite": true,
				"outDir": "./target",
			},
			"include": ["./src/**/*"]
		}"#
            .to_string(),
        ),
        (
            "/user/username/projects/myproject/src/main.ts".to_string(),
            "\n\t\t\timport { foo } from './helpers/functions';\n\t\t\texport { foo };".to_string(),
        ),
        (
            "/user/username/projects/myproject/src/helpers/functions.ts".to_string(),
            "export const foo = 1;".to_string(),
        ),
    ]
}

// projectcollectionbuilder_test.go:895
fn apply_indirect_project_files(files: &mut Files, project_index: usize, compiler_options: &str) {
    for (k, v) in files_for_indirect_project(project_index, compiler_options) {
        set(files, &k, &v);
    }
}

// projectcollectionbuilder_test.go:899
fn files_for_indirect_project(project_index: usize, compiler_options: &str) -> Files {
    vec![
        (
            format!("/user/username/projects/myproject/tsconfig-indirect{project_index}.json"),
            format!(
                r#"{{
			"compilerOptions": {{
				"composite": true,
				"outDir": "./target/",
				{compiler_options}
			}},
			"files": [
				"./indirect{project_index}/main.ts"
			],
			"references": [
				{{
				"path": "./tsconfig-src.json"
				}}
			]
		}}"#
            ),
        ),
        (
            format!("/user/username/projects/myproject/indirect{project_index}/main.ts"),
            "export const indirect = 1;".to_string(),
        ),
    ]
}

const MAIN_URI: &str = "file:///user/username/projects/myproject/src/main.ts";

fn open_main<'db>(db: tsrs_compiler::ProgramDb<'db>, session: &Session<'db>, files: &Files) {
    session.did_open_file(
        db,
        &ctx(),
        uri(MAIN_URI),
        1,
        get(files, "/user/username/projects/myproject/src/main.ts"),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );
}

// Close the file and open one in an inferred project.
fn close_and_open_dummy<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    session: &Session<'db>,
    uri_to_close: &str,
) {
    session.did_close_file(db, &ctx(), uri(uri_to_close));
    session.did_open_file(
        db,
        &ctx(),
        uri("file:///user/username/workspaces/dummy/dummy.ts"),
        1,
        "const x = 1;".to_string(),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );
    let snapshot = session.snapshot();
    assert_eq!(snapshot.project_collection.projects().len(), 1);
    assert!(snapshot.project_collection.inferred_project().is_some());
}

fn has_config(session: &Session<'_>, path: &str) -> bool {
    session.snapshot().config_file_registry.get_config(&p(path)).is_some()
}

fn same<'db>(a: Option<&Shared<Project<'db>>>, b: Option<&Shared<Project<'db>>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Shared::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn default_config_file_name(session: &Session<'_>, u: &str) -> String {
    session
        .snapshot()
        .get_default_project(&uri(u))
        .expect("file should have a default project")
        .config_file_name()
        .to_string()
}

// projectcollectionbuilder_test.go:28
#[test]
fn does_not_rebuild_later_references_after_loading_the_default_project() {
    tsrs_compiler::with_session(|db| {
        let files = [
            (
                "/project/tsconfig.json",
                r#"{"files": [], "references": [{"path": "./tsconfig.app.json"}, {"path": "./tsconfig.node.json"}, {"path": "./tsconfig.tools.json"}]}"#,
            ),
            ("/project/tsconfig.app.json", r#"{"include": ["src"]}"#),
            ("/project/tsconfig.node.json", r#"{"files": ["vite.config.ts"]}"#),
            ("/project/vite.config.ts", "export default {};"),
            ("/project/tsconfig.tools.json", r#"{"files": ["tools.ts"]}"#),
            ("/project/tools.ts", "export {};"),
            ("/project/src/a.ts", "export const a = 1;"),
            ("/project/src/b.ts", "export const b = 2;"),
            ("/project/src/c.ts", "export const c = 3;"),
        ];
        let (session, utils) = setup(db, &files);
        for (i, name) in ["a", "b", "c"].into_iter().enumerate() {
            session.wait_for_background_tasks();
            let log_start = utils.logs().len();
            let file_name = format!("/project/src/{name}.ts");
            let file_uri = format!("file://{file_name}");
            let content = files.iter().find(|(k, _)| *k == file_name).unwrap().1;
            session.did_open_file(
                db,
                &ctx(),
                uri(&file_uri),
                1,
                content.to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            session.get_language_service(db, &ctx(), &uri(&file_uri)).unwrap();
            assert_eq!(default_config_file_name(&session, &file_uri), "/project/tsconfig.app.json");
            session.wait_for_background_tasks();
            if i > 0 {
                let logs = utils.logs();
                let open_logs = &logs[log_start..];
                assert_eq!(
                    open_logs
                        .matches("Program update for /project/tsconfig.node.json completed")
                        .count(),
                    0
                );
                assert_eq!(
                    open_logs
                        .matches("Program update for /project/tsconfig.tools.json completed")
                        .count(),
                    0
                );
            }
            session.did_close_file(db, &ctx(), uri(&file_uri));
        }
    });
}

// projectcollectionbuilder_test.go:66
#[test]
fn preserves_reference_order_and_breadth_first_project_selection() {
    tsrs_compiler::with_session(|db| {
        for (name, first_config, want) in [
            ("first direct match", r#"{"files": ["src/main.ts"]}"#, "/project/first.json"),
            ("first match through import", r#"{"files": ["entry.ts"]}"#, "/project/first.json"),
            (
                "later direct match before deeper reference",
                r#"{"files": [], "references": [{"path": "./deep.json"}]}"#,
                "/project/second.json",
            ),
        ] {
            let files = [
                (
                    "/project/tsconfig.json",
                    r#"{"files": [], "references": [{"path": "./first.json"}, {"path": "./second.json"}]}"#,
                ),
                ("/project/first.json", first_config),
                ("/project/second.json", r#"{"files": ["src/main.ts"]}"#),
                ("/project/deep.json", r#"{"files": ["src/main.ts"]}"#),
                ("/project/entry.ts", r#"import "./src/main";"#),
                ("/project/src/main.ts", "export const value = 1;"),
            ];
            let (session, _) = setup(db, &files);
            let main_uri = "file:///project/src/main.ts";
            session.did_open_file(
                db,
                &ctx(),
                uri(main_uri),
                1,
                "export const value = 1;".to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            assert_eq!(default_config_file_name(&session, main_uri), want, "{name}");
        }
    });
}

// projectcollectionbuilder_test.go:98
#[test]
fn cached_matches_do_not_change_project_selection() {
    tsrs_compiler::with_session(|db| {
        struct Case {
            name: &'static str,
            first_config: &'static str,
            warm_file: &'static str,
            changed_file: &'static str,
            new_content: &'static str,
            want: &'static str,
        }
        for test in [
            Case {
                name: "earlier candidate wins over cached later match",
                first_config: r#"{"files": ["main.ts"]}"#,
                warm_file: "anchor.ts",
                changed_file: "",
                new_content: "",
                want: "/project/first.json",
            },
            Case {
                name: "config change invalidates cached match",
                first_config: r#"{"files": ["entry.ts", "main.ts"]}"#,
                warm_file: "entry.ts",
                changed_file: "/project/first.json",
                new_content: r#"{"files": ["other.ts"]}"#,
                want: "/project/second.json",
            },
            Case {
                name: "source change invalidates cached match",
                first_config: r#"{"files": ["entry.ts"]}"#,
                warm_file: "entry.ts",
                changed_file: "/project/entry.ts",
                new_content: "export {};",
                want: "/project/second.json",
            },
        ] {
            let files = [
                (
                    "/project/tsconfig.json",
                    r#"{"files": [], "references": [{"path": "./first.json"}, {"path": "./second.json"}]}"#,
                ),
                ("/project/first.json", test.first_config),
                ("/project/second.json", r#"{"files": ["main.ts", "anchor.ts"]}"#),
                ("/project/main.ts", "export const value = 1;"),
                ("/project/entry.ts", r#"import "./main";"#),
                ("/project/anchor.ts", "export {};"),
                ("/project/other.ts", "export {};"),
            ];
            let (session, utils) = setup(db, &files);
            let warm_uri = format!("file:///project/{}", test.warm_file);
            let warm_content =
                files.iter().find(|(k, _)| *k == format!("/project/{}", test.warm_file)).unwrap().1;
            session.did_open_file(
                db,
                &ctx(),
                uri(&warm_uri),
                1,
                warm_content.to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            session.did_close_file(db, &ctx(), uri(&warm_uri));
            if !test.changed_file.is_empty() {
                utils.fs().write_file(test.changed_file, test.new_content).unwrap();
                session.did_change_watched_files(
                    db,
                    &ctx(),
                    &[lsproto::FileEvent {
                        uri: uri(&format!("file://{}", test.changed_file)),
                        type_: lsproto::FileChangeType::CHANGED,
                    }],
                );
            }
            let main_uri = "file:///project/main.ts";
            session.did_open_file(
                db,
                &ctx(),
                uri(main_uri),
                1,
                "export const value = 1;".to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            assert_eq!(default_config_file_name(&session, main_uri), test.want, "{}", test.name);
        }
    });
}

// projectcollectionbuilder_test.go:162
#[test]
fn mixed_find_and_create_requests_preserve_project_selection() {
    tsrs_compiler::with_session(|db| {
        for (name, loaded, updated_b_config, want) in [
            ("loaded project keeps its earlier find position", true, "", "/project/b.json"),
            ("unloaded project can still be created", false, "", "/project/b.json"),
            (
                "dirty project keeps its earlier position after refresh",
                true,
                r#"{"files": ["b.ts", "main.ts", "a.ts"]}"#,
                "/project/b.json",
            ),
            ("dirty project loses stale match", true, r#"{"files": ["b.ts"]}"#, "/project/c.json"),
        ] {
            let files = [
                (
                    "/project/tsconfig.json",
                    r#"{"files": [], "references": [{"path": "./find.json"}, {"path": "./create.json"}]}"#,
                ),
                (
                    "/project/find.json",
                    r#"{"compilerOptions": {"disableReferencedProjectLoad": true}, "files": [], "references": [{"path": "./a.json"}, {"path": "./b.json"}]}"#,
                ),
                (
                    "/project/create.json",
                    r#"{"files": [], "references": [{"path": "./c.json"}, {"path": "./a.json"}, {"path": "./b.json"}]}"#,
                ),
                ("/project/a.json", r#"{"files": ["a.ts"]}"#),
                ("/project/b.json", r#"{"files": ["main.ts", "b.ts"]}"#),
                (
                    "/project/c.json",
                    if loaded {
                        r#"{"files": ["main.ts", "c.ts"]}"#
                    } else {
                        r#"{"files": ["c.ts"]}"#
                    },
                ),
                ("/project/a.ts", "export {};"),
                ("/project/b.ts", "export {};"),
                ("/project/c.ts", "export {};"),
                ("/project/main.ts", "export {};"),
            ];

            let (session, utils) = setup(db, &files);
            if loaded {
                for file_name in ["/project/b.ts", "/project/c.ts"] {
                    session.did_open_file(
                        db,
                        &ctx(),
                        uri(&format!("file://{file_name}")),
                        1,
                        "export {};".to_string(),
                        lsproto::LanguageKind::TYPE_SCRIPT,
                    );
                }
                let snapshot = session.snapshot();
                for config_path in ["/project/b.json", "/project/c.json"] {
                    let project = snapshot
                        .project_collection
                        .configured_project(&p(config_path))
                        .unwrap_or_else(|| panic!("{name}: {config_path} should be loaded"));
                    assert!(!project.is_dirty(), "{name}");
                    assert!(project.has_file("/project/main.ts"), "{name}");
                }
            } else {
                assert!(
                    session
                        .snapshot()
                        .project_collection
                        .configured_project(&p("/project/b.json"))
                        .is_none(),
                    "{name}"
                );
            }

            if !updated_b_config.is_empty() {
                utils.fs().write_file("/project/b.json", updated_b_config).unwrap();
                session.did_change_watched_files(
                    db,
                    &ctx(),
                    &[lsproto::FileEvent {
                        uri: uri("file:///project/b.json"),
                        type_: lsproto::FileChangeType::CHANGED,
                    }],
                );
            }
            let main_uri = "file:///project/main.ts";
            session.did_open_file(
                db,
                &ctx(),
                uri(main_uri),
                1,
                "export {};".to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            assert_eq!(default_config_file_name(&session, main_uri), want, "{name}");
        }
    });
}

// projectcollectionbuilder_test.go:226
#[test]
fn registered_but_unbuilt_project_waits_for_its_create_position() {
    tsrs_compiler::with_session(|db| {
        let files = [
            (
                "/project/tsconfig.json",
                r#"{"files": [], "references": [{"path": "./find.json"}, {"path": "./create.json"}]}"#,
            ),
            (
                "/project/find.json",
                r#"{"compilerOptions": {"disableReferencedProjectLoad": true}, "files": [], "references": [{"path": "./b"}]}"#,
            ),
            (
                "/project/create.json",
                r#"{"files": [], "references": [{"path": "./c.json"}, {"path": "./b"}]}"#,
            ),
            ("/project/c.json", r#"{"files": ["main.ts"]}"#),
            (
                "/project/b/tsconfig.json",
                r#"{"files": ["../main.ts"], "references": [{"path": "./child"}]}"#,
            ),
            (
                "/project/b/child/tsconfig.json",
                r#"{"compilerOptions": {"composite": true}, "files": ["child.ts"]}"#,
            ),
            ("/project/b/child/child.ts", "export {};"),
            ("/project/main.ts", "export {};"),
        ];
        let (session, _) = setup(db, &files);
        session.did_open_file(
            db,
            &ctx(),
            uri("file:///project/b/child/child.ts"),
            1,
            "export {};".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let registered_project = session
            .snapshot()
            .project_collection
            .configured_project(&p("/project/b/tsconfig.json"))
            .expect("the ancestor project should be registered");
        assert!(registered_project.program.is_none());

        let main_uri = "file:///project/main.ts";
        session.did_open_file(
            db,
            &ctx(),
            uri(main_uri),
            1,
            "export {};".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        assert_eq!(default_config_file_name(&session, main_uri), "/project/c.json");
    });
}

// projectcollectionbuilder_test.go:253
#[test]
fn cached_source_redirect_does_not_prune_a_later_direct_match() {
    tsrs_compiler::with_session(|db| {
        let files = [
            (
                "/project/tsconfig.json",
                r#"{"files": [], "references": [{"path": "./first.json"}, {"path": "./second.json"}]}"#,
            ),
            (
                "/project/first.json",
                r#"{"files": ["entry.ts"], "references": [{"path": "./redirect.json"}]}"#,
            ),
            ("/project/second.json", r#"{"files": ["main.ts"]}"#),
            (
                "/project/redirect.json",
                r#"{"compilerOptions": {"composite": true}, "files": ["main.ts"]}"#,
            ),
            ("/project/entry.ts", r#"import "./main";"#),
            ("/project/main.ts", "export const value = 1;"),
        ];
        let (session, _) = setup(db, &files);

        let entry_uri = "file:///project/entry.ts";
        session.did_open_file(
            db,
            &ctx(),
            uri(entry_uri),
            1,
            r#"import "./main";"#.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let first = session
            .snapshot()
            .get_default_project(&uri(entry_uri))
            .expect("entry.ts should have a project");
        assert_eq!(first.config_file_name(), "/project/first.json");
        assert!(!first.is_dirty());
        assert!(first.program.as_deref().unwrap().get_source_file("/project/main.ts").is_some());
        assert!(first.is_source_from_project_reference(&p("/project/main.ts")));

        let main_uri = "file:///project/main.ts";
        session.did_open_file(
            db,
            &ctx(),
            uri(main_uri),
            1,
            "export const value = 1;".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        assert_eq!(default_config_file_name(&session, main_uri), "/project/second.json");
    });
}

// projectcollectionbuilder_test.go:283
#[test]
fn when_project_found_is_solution_referencing_default_project_directly() {
    tsrs_compiler::with_session(|db| {
        let files = files_for_solution_config_file(&["./tsconfig-src.json"], "", &[]);
        let (session, _) = setup(db, &refs(&files));

        // Ensure configured project is found for open file
        open_main(db, &session, &files);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 1);
        assert!(
            snapshot
                .project_collection
                .configured_project(&p("/user/username/projects/myproject/tsconfig-src.json"))
                .is_some()
        );

        // Ensure request can use existing snapshot
        session.get_language_service(db, &ctx(), &uri(MAIN_URI)).unwrap();
        let request_snapshot = session.snapshot();
        assert!(Arc::ptr_eq(&request_snapshot, &snapshot));

        // Searched configs should be present while file is open
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig.json"),
            "solution config should be present"
        );
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"),
            "direct reference should be present"
        );

        close_and_open_dummy(db, &session, MAIN_URI);

        // Config files should have been released
        assert!(!has_config(&session, "/user/username/projects/myproject/tsconfig.json"));
        assert!(!has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"));
    });
}

// projectcollectionbuilder_test.go:319
#[test]
fn when_project_found_is_solution_referencing_default_project_indirectly() {
    tsrs_compiler::with_session(|db| {
        let mut files = files_for_solution_config_file(
            &["./tsconfig-indirect1.json", "./tsconfig-indirect2.json"],
            "",
            &[],
        );
        apply_indirect_project_files(&mut files, 1, "");
        apply_indirect_project_files(&mut files, 2, "");
        let (session, _) = setup(db, &refs(&files));

        // Ensure configured project is found for open file
        open_main(db, &session, &files);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 1);
        let src_project = snapshot
            .project_collection
            .configured_project(&p("/user/username/projects/myproject/tsconfig-src.json"));
        assert!(src_project.is_some());

        // Verify the default project is the source project
        assert!(same(
            (snapshot.get_default_project(&uri(MAIN_URI))).as_ref(),
            (src_project).as_ref()
        ));

        // Searched configs should be present while file is open
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig.json"),
            "solution config should be present"
        );
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig-indirect1.json"),
            "direct reference should be present"
        );
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"),
            "indirect reference should be present"
        );

        close_and_open_dummy(db, &session, MAIN_URI);

        // Config files should be released
        for config in [
            "tsconfig.json",
            "tsconfig-src.json",
            "tsconfig-indirect1.json",
            "tsconfig-indirect2.json",
        ] {
            assert!(
                !has_config(&session, &format!("/user/username/projects/myproject/{config}")),
                "{config}"
            );
        }
    });
}

// projectcollectionbuilder_test.go:359
#[test]
fn when_project_found_is_solution_with_disable_referenced_project_load_referencing_default_project_directly()
 {
    tsrs_compiler::with_session(|db| {
        let files = files_for_solution_config_file(
            &["./tsconfig-src.json"],
            r#""disableReferencedProjectLoad": true"#,
            &[],
        );
        let (session, _) = setup(db, &refs(&files));

        // Ensure no configured project is created due to disableReferencedProjectLoad
        open_main(db, &session, &files);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 1);
        assert!(
            snapshot
                .project_collection
                .configured_project(&p("/user/username/projects/myproject/tsconfig-src.json"))
                .is_none()
        );

        // Should use inferred project instead
        let default_project = snapshot.get_default_project(&uri(MAIN_URI)).unwrap();
        assert_eq!(default_project.kind, Kind::Inferred);

        // Searched configs should be present while file is open
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig.json"),
            "solution config should be present"
        );
        assert!(
            !has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"),
            "direct reference should not be present"
        );

        close_and_open_dummy(db, &session, MAIN_URI);

        // Config files should be released
        assert!(!has_config(&session, "/user/username/projects/myproject/tsconfig.json"));
        assert!(!has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"));
    });
}

// projectcollectionbuilder_test.go:394
#[test]
fn when_project_found_is_solution_referencing_default_project_indirectly_through_disable_referenced_project_load()
 {
    tsrs_compiler::with_session(|db| {
        let mut files = files_for_solution_config_file(&["./tsconfig-indirect1.json"], "", &[]);
        apply_indirect_project_files(&mut files, 1, r#""disableReferencedProjectLoad": true"#);
        let (session, _) = setup(db, &refs(&files));

        // Ensure no configured project is created due to disableReferencedProjectLoad in indirect project
        open_main(db, &session, &files);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 1);
        assert!(
            snapshot
                .project_collection
                .configured_project(&p("/user/username/projects/myproject/tsconfig-src.json"))
                .is_none()
        );

        // Should use inferred project instead
        assert_eq!(snapshot.get_default_project(&uri(MAIN_URI)).unwrap().kind, Kind::Inferred);

        // Searched configs should be present while file is open
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig.json"),
            "solution config should be present"
        );
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig-indirect1.json"),
            "solution direct reference should be present"
        );
        assert!(
            !has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"),
            "indirect reference should not be present"
        );

        close_and_open_dummy(db, &session, MAIN_URI);

        // Config files should be released
        for config in ["tsconfig.json", "tsconfig-src.json", "tsconfig-indirect1.json"] {
            assert!(
                !has_config(&session, &format!("/user/username/projects/myproject/{config}")),
                "{config}"
            );
        }
    });
}

// projectcollectionbuilder_test.go:432
#[test]
fn when_project_found_is_solution_referencing_default_project_indirectly_through_disable_referenced_project_load_in_one_but_without_it_in_another()
 {
    tsrs_compiler::with_session(|db| {
        let mut files = files_for_solution_config_file(
            &["./tsconfig-indirect1.json", "./tsconfig-indirect2.json"],
            "",
            &[],
        );
        apply_indirect_project_files(&mut files, 1, r#""disableReferencedProjectLoad": true"#);
        apply_indirect_project_files(&mut files, 2, "");
        let (session, _) = setup(db, &refs(&files));

        // Ensure configured project is found through the indirect project without disableReferencedProjectLoad
        open_main(db, &session, &files);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 1);
        let src_project = snapshot
            .project_collection
            .configured_project(&p("/user/username/projects/myproject/tsconfig-src.json"));
        assert!(src_project.is_some());

        // Verify the default project is the source project (found through indirect2, not indirect1)
        assert!(same(
            (snapshot.get_default_project(&uri(MAIN_URI))).as_ref(),
            (src_project).as_ref()
        ));

        // Searched configs should be present while file is open
        for config in [
            "tsconfig.json",
            "tsconfig-indirect1.json",
            "tsconfig-indirect2.json",
            "tsconfig-src.json",
        ] {
            assert!(
                has_config(&session, &format!("/user/username/projects/myproject/{config}")),
                "{config} should be present"
            );
        }

        close_and_open_dummy(db, &session, MAIN_URI);

        // Config files should be released
        for config in [
            "tsconfig.json",
            "tsconfig-src.json",
            "tsconfig-indirect1.json",
            "tsconfig-indirect2.json",
        ] {
            assert!(
                !has_config(&session, &format!("/user/username/projects/myproject/{config}")),
                "{config}"
            );
        }
    });
}

// projectcollectionbuilder_test.go:473
#[test]
fn when_project_found_is_project_with_own_files_referencing_the_file_from_referenced_project() {
    tsrs_compiler::with_session(|db| {
        let mut files =
            files_for_solution_config_file(&["./tsconfig-src.json"], "", &[r#""./own/main.ts""#]);
        set(
            &mut files,
            "/user/username/projects/myproject/own/main.ts",
            "\n\t\t\timport { foo } from '../src/main';\n\t\t\tfoo;\n\t\t\texport function bar() {}\n\t\t",
        );
        let (session, _) = setup(db, &refs(&files));

        // Ensure configured project is found for open file - should load both projects
        open_main(db, &session, &files);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 2);
        let src_project = snapshot
            .project_collection
            .configured_project(&p("/user/username/projects/myproject/tsconfig-src.json"));
        assert!(src_project.is_some());
        assert!(
            snapshot
                .project_collection
                .configured_project(&p("/user/username/projects/myproject/tsconfig.json"))
                .is_some()
        );

        // Verify the default project is the source project
        assert!(same(
            (snapshot.get_default_project(&uri(MAIN_URI))).as_ref(),
            (src_project).as_ref()
        ));

        // Searched configs should be present while file is open
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig.json"),
            "solution config should be present"
        );
        assert!(
            has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"),
            "direct reference should be present"
        );

        close_and_open_dummy(db, &session, MAIN_URI);

        // Config files should be released
        assert!(!has_config(&session, "/user/username/projects/myproject/tsconfig.json"));
        assert!(!has_config(&session, "/user/username/projects/myproject/tsconfig-src.json"));
    });
}

// projectcollectionbuilder_test.go:515
#[test]
fn when_file_is_not_part_of_first_config_tree_found_looks_into_ancestor_folder_and_its_references_to_find_default_project()
 {
    tsrs_compiler::with_session(|db| {
        let files: Files = [
        (
            "/home/src/projects/project/app/Component-demos.ts",
            "\n                import * as helpers from 'demos/helpers';\n                export const demo = () => {\n                    helpers;\n                }\n            ",
        ),
        ("/home/src/projects/project/app/Component.ts", "export const Component = () => {}"),
        (
            "/home/src/projects/project/app/tsconfig.json",
            r#"{
				"compilerOptions": {
					"composite": true,
					"outDir": "../app-dist/",
				},
				"include": ["**/*"],
				"exclude": ["**/*-demos.*"],
			}"#,
        ),
        ("/home/src/projects/project/demos/helpers.ts", "export const foo = 1;"),
        (
            "/home/src/projects/project/demos/tsconfig.json",
            r#"{
				"compilerOptions": {
					"composite": true,
					"rootDir": "../",
					"outDir": "../demos-dist/",
					"paths": {
						"demos/*": ["./*"],
					},
				},
				"include": [
					"**/*",
					"../app/**/*-demos.*",
				],
			}"#,
        ),
        (
            "/home/src/projects/project/tsconfig.json",
            r#"{
				"compilerOptions": {
					"outDir": "./dist/",
				},
				"references": [
					{ "path": "./demos/tsconfig.json" },
					{ "path": "./app/tsconfig.json" },
				],
				"files": []
			}"#,
        ),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
        let (session, _) = setup(db, &refs(&files));
        let u = "file:///home/src/projects/project/app/Component-demos.ts";

        // Ensure configured project is found for open file
        session.did_open_file(
            db,
            &ctx(),
            uri(u),
            1,
            get(&files, "/home/src/projects/project/app/Component-demos.ts"),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 2);
        let demo_project = snapshot
            .project_collection
            .configured_project(&p("/home/src/projects/project/demos/tsconfig.json"));
        assert!(demo_project.is_some());
        assert!(
            snapshot
                .project_collection
                .configured_project(&p("/home/src/projects/project/tsconfig.json"))
                .is_some()
        );

        // Verify the default project is the demos project (not the app project that excludes demos files)
        assert!(same((snapshot.get_default_project(&uri(u))).as_ref(), (demo_project).as_ref()));

        // Searched configs should be present while file is open
        assert!(
            has_config(&session, "/home/src/projects/project/app/tsconfig.json"),
            "app config should be present"
        );
        assert!(
            has_config(&session, "/home/src/projects/project/demos/tsconfig.json"),
            "demos config should be present"
        );
        assert!(
            has_config(&session, "/home/src/projects/project/tsconfig.json"),
            "solution config should be present"
        );

        close_and_open_dummy(db, &session, u);

        // Config files should be released
        assert!(!has_config(&session, "/home/src/projects/project/app/tsconfig.json"));
        assert!(!has_config(&session, "/home/src/projects/project/demos/tsconfig.json"));
        assert!(!has_config(&session, "/home/src/projects/project/tsconfig.json"));
    });
}

// projectcollectionbuilder_test.go:595
#[test]
fn when_dts_file_is_next_to_ts_file_and_included_as_root_in_referenced_project() {
    tsrs_compiler::with_session(|db| {
        let files: Files = [
        (
            "/home/src/projects/project/src/index.d.ts",
            "\n                 declare global {\n                    interface Window {\n                        electron: ElectronAPI\n                        api: unknown\n                    }\n                }\n            ",
        ),
        ("/home/src/projects/project/src/index.ts", "const api = {}"),
        (
            "/home/src/projects/project/tsconfig.json",
            r#"{
				"include": [
					"src/*.d.ts",
				],
				"references": [{ "path": "./tsconfig.node.json" }],
			}"#,
        ),
        (
            "/home/src/projects/project/tsconfig.node.json",
            r#"{
				"include": ["src/**/*"],
                "compilerOptions": {
                    "composite": true,
                },
			}"#,
        ),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
        let (session, _) = setup(db, &refs(&files));
        let u = "file:///home/src/projects/project/src/index.d.ts";

        // Ensure configured projects are found for open file
        session.did_open_file(
            db,
            &ctx(),
            uri(u),
            1,
            get(&files, "/home/src/projects/project/src/index.d.ts"),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 2);
        assert!(
            snapshot
                .project_collection
                .configured_project(&p("/home/src/projects/project/tsconfig.json"))
                .is_some()
        );

        // Verify the default project is inferred
        assert_eq!(snapshot.get_default_project(&uri(u)).unwrap().kind, Kind::Inferred);

        // Searched configs should be present while file is open
        assert!(
            has_config(&session, "/home/src/projects/project/tsconfig.json"),
            "root config should be present"
        );
        assert!(
            has_config(&session, "/home/src/projects/project/tsconfig.node.json"),
            "node config should be present"
        );

        close_and_open_dummy(db, &session, u);

        // Config files should be released
        assert!(!has_config(&session, "/home/src/projects/project/tsconfig.json"));
        assert!(!has_config(&session, "/home/src/projects/project/tsconfig.node.json"));
    });
}

// projectcollectionbuilder_test.go:653
#[test]
fn issue_1630() {
    tsrs_compiler::with_session(|db| {
        let files: &[(&str, &str)] = &[
            (
                "/project/lib/tsconfig.json",
                r#"{
				"files": ["a.ts"]
			}"#,
            ),
            ("/project/lib/a.ts", "export const a = 1;"),
            ("/project/lib/b.ts", "export const b = 1;"),
            (
                "/project/tsconfig.json",
                r#"{
				"files": [],
				"references": [{ "path": "./lib" }],
				"compilerOptions": {
					"disableReferencedProjectLoad": true
				}
			}"#,
            ),
            ("/project/index.ts", ""),
        ];

        let (session, _) = setup(db, files);

        // opening b.ts puts /project/lib/tsconfig.json in the config file registry and creates the project,
        // but the project is ultimately not a match
        session.did_open_file(
            db,
            &ctx(),
            uri("file:///project/lib/b.ts"),
            1,
            "export const b = 1;".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        // opening an unrelated file triggers cleanup of /project/lib/tsconfig.json since no open file is part of that project,
        // but will keep the config file in the registry since lib/b.ts is still open
        session.did_open_file(
            db,
            &ctx(),
            uri("untitled:Untitled-1"),
            1,
            String::new(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        // Opening index.ts searches /project/tsconfig.json and then checks /project/lib/tsconfig.json without opening it.
        session.did_open_file(
            db,
            &ctx(),
            uri("file:///project/index.ts"),
            1,
            String::new(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
    });
}

// projectcollectionbuilder_test.go:685
#[test]
fn inferred_project_root_files_are_in_stable_order() {
    tsrs_compiler::with_session(|db| {
        let files: &[(&str, &str)] = &[
            ("/project/a.ts", "export const a = 1;"),
            ("/project/b.ts", "export const b = 1;"),
            ("/project/c.ts", "export const c = 1;"),
        ];

        let (session, _) = setup(db, files);

        // b, c, a
        for name in ["b", "c", "a"] {
            session.did_open_file(
                db,
                &ctx(),
                uri(&format!("file:///project/{name}.ts")),
                1,
                format!("export const {name} = 1;"),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
        }

        let snapshot = session.snapshot();
        assert_eq!(snapshot.project_collection.projects().len(), 1);
        let inferred_project = snapshot.project_collection.inferred_project().unwrap();
        assert_eq!(
            inferred_project.program.as_deref().unwrap().command_line().file_names(),
            &["/project/a.ts", "/project/b.ts", "/project/c.ts"]
        );
    });
}

// projectcollectionbuilder_test.go:714
#[test]
fn project_lookup_terminates() {
    tsrs_compiler::with_session(|db| {
        let files: &[(&str, &str)] = &[
            (
                "/tsconfig.json",
                r#"{
				"files": [],
				"references": [
					{
						"path": "./packages/pkg1"
					},
					{
						"path": "./packages/pkg2"
					},
				]
			}"#,
            ),
            (
                "/packages/pkg1/tsconfig.json",
                r#"{
				"include": ["src/**/*.ts"],
				"compilerOptions": {
					"composite": true,
				},
				"references": [
					{
						"path": "../pkg2"
					},
				]
			}"#,
            ),
            (
                "/packages/pkg2/tsconfig.json",
                r#"{
				"include": ["src/**/*.ts"],
				"compilerOptions": {
					"composite": true,
				},
				"references": [
					{
						"path": "../pkg1"
					},
				]
			}"#,
            ),
            ("/script.ts", "export const a = 1;"),
        ];
        let (session, _) = setup(db, files);
        session.did_open_file(
            db,
            &ctx(),
            uri("file:///script.ts"),
            1,
            "export const a = 1;".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        // Test should terminate
    });
}

// projectcollectionbuilder_test.go:757
#[test]
fn file_moves_to_inferred_project_after_import_is_deleted() {
    tsrs_compiler::with_session(|db| {
        let files: &[(&str, &str)] = &[
            ("/project/tsconfig.json", r#"{"compilerOptions": {"strict": true}}"#),
            ("/project/index.ts", r#"import { helper } from "./node_modules/dep/index";"#),
            ("/project/node_modules/dep/index.d.ts", "export declare function helper(): void;"),
        ];
        let (session, _) = setup(db, files);

        // Step 1: Open the project root file
        let root_uri = uri("file:///project/index.ts");
        session.did_open_file(
            db,
            &ctx(),
            root_uri.clone(),
            1,
            files[1].1.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx(), &root_uri).unwrap();

        // Step 2: Open the node_modules dependency file - should be in the configured project
        let dep_uri = uri("file:///project/node_modules/dep/index.d.ts");
        session.did_open_file(
            db,
            &ctx(),
            dep_uri.clone(),
            1,
            files[2].1.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );

        let snapshot = session.snapshot();
        let configured_project =
            snapshot.project_collection.configured_project(&p("/project/tsconfig.json"));
        assert!(configured_project.is_some(), "configured project should exist");
        assert!(
            same((snapshot.get_default_project(&dep_uri)).as_ref(), (configured_project).as_ref()),
            "dependency should be in the configured project initially"
        );

        // Step 3: Delete the import from the root file
        session.did_change_file(
            db,
            &ctx(),
            root_uri,
            2,
            vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                    text: "// import removed".to_string(),
                }),
                ..Default::default()
            }],
        );

        // Step 4: Request language service for the dependency - it should now be in an inferred project
        session.get_language_service(db, &ctx(), &dep_uri).unwrap();

        let snapshot = session.snapshot();
        let default_project = snapshot
            .get_default_project(&dep_uri)
            .expect("dependency should have a default project");
        assert_eq!(
            default_project.kind,
            Kind::Inferred,
            "dependency should be in an inferred project after import is deleted"
        );
    });
}

// projectcollectionbuilder_test.go:801
#[test]
fn should_update_project_on_package_json_change() {
    tsrs_compiler::with_session(|db| {
        let files: &[(&str, &str)] = &[
            (
                "/home/projects/myproject/tsconfig.json",
                r#"{
				"compilerOptions": {
					"module": "nodenext",
					"moduleResolution": "nodenext",
					"noLib": true,
					"noEmit": true
				}
			}"#,
            ),
            (
                "/home/projects/myproject/package.json",
                r##"{
				"name": "myproject",
				"type": "module",
				"imports": {
					"#utils": "./src/utils.ts"
				}
			}"##,
            ),
            ("/home/projects/myproject/src/index.ts", r##"import { add } from "#utils";"##),
            (
                "/home/projects/myproject/src/utils.ts",
                "export function add(a: number, b: number) { return a + b; }",
            ),
        ];

        let (session, utils) = setup(db, files);
        let index_uri = uri("file:///home/projects/myproject/src/index.ts");
        session.did_open_file(
            db,
            &ctx(),
            index_uri.clone(),
            1,
            files[2].1.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );

        // Verify initial state: #utils resolves to utils.ts, so utils.ts is in the program
        let program =
            session.get_language_service(db, &ctx(), &index_uri).unwrap().get_program().to_arc();
        assert_eq!(
            program.get_semantic_diagnostics(&ctx(), None).len(),
            0,
            "should have no diagnostics with correct package.json"
        );

        // Now change the package.json to point #utils at a non-existent file
        utils
            .fs()
            .write_file(
                "/home/projects/myproject/package.json",
                r##"{
			"name": "myproject",
			"type": "module",
			"imports": {
				"#utils": "./src/nonexistent.ts"
			}
		}"##,
            )
            .unwrap();
        session.did_change_watched_files(
            db,
            &ctx(),
            &[lsproto::FileEvent {
                uri: uri("file:///home/projects/myproject/package.json"),
                type_: lsproto::FileChangeType::CHANGED,
            }],
        );

        let updated_program =
            session.get_language_service(db, &ctx(), &index_uri).unwrap().get_program().to_arc();
        assert_eq!(
            updated_program.get_semantic_diagnostics(&ctx(), None).len(),
            1,
            "should have diagnostics after package.json change"
        );
    });
}
