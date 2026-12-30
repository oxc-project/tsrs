// Port of tsc/internal/project/snapshot_test.go (TestSnapshot). Only the subtests that exercise
// Session.APIUpdate and idle cleanup are ported so far.

use std::sync::Arc;

use tsrs_core::collections::new_set_from_items;
use tsrs_core::context::Context;
use tsrs_core::tspath::Path;
use tsrs_lsproto as lsproto;
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_project::dirty::Shared;
use tsrs_project::filechange::{FileChange, FileChangeKind, FileChangeSummary};
use tsrs_project::parsecache::parse_cache_key_for_file;
use tsrs_project::project::{Project, new_synthetic_project_id};
use tsrs_project::session::{Session, SessionInit, SessionOptions, UpdateReason, new_session};
use tsrs_project::snapshot::{APISnapshotRequest, SnapshotChange};

// snapshot_test.go:23
fn setup<'db>(db: tsrs_compiler::ProgramDb<'db>, files: &[(&str, &str)]) -> Arc<Session<'db>> {
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(
        files.iter().map(|(k, v)| (k.to_string(), vfstest::MapFile::from(v.to_string()))),
        false, /*useCaseSensitiveFileNames*/
    ))));
    new_session(
        db,
        &SessionInit {
            background_ctx: Context::background(),
            options: Arc::new(SessionOptions {
                current_directory: "/".to_string(),
                default_library_path: bundled::lib_path(),
                typings_location: "/home/src/Library/Caches/typescript".to_string(),
                position_encoding: lsproto::PositionEncodingKind::UTF8,
                watch_enabled: false,
                logging_enabled: false,
                ..Default::default()
            }),
            fs,
            client: None,
            logger: None,
            npm_executor: None,
            spawner: None,
            content_mapper_logger: None,
            parse_cache: None,
            content_mapped_parse_cache: None,
        },
    )
}

#[test]
fn source_file_leases_release_the_last_cache_reference_on_unwind() {
    tsrs_compiler::with_session(|db| {
        let session = setup(db, &[]);
        let host = session.snapshot_host();
        let options = tsrs_ast::SourceFileParseOptions {
            file_name: "/lease.ts".to_string(),
            path: Path::from("/lease.ts"),
            ..Default::default()
        };
        let text = "export const value = 1;";
        let first = host.acquire_source_file(options, text, tsrs_core::ScriptKind::TS);
        let key = first.key().clone();
        let second = host.acquire_existing_source_file(key.clone()).expect("file is cached");
        assert!(first.source_file().same_file(second.source_file()));

        drop(first);
        assert!(host.parse_cache.has(&key));
        assert_eq!(second.source_file().text(), text);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _lease = second;
            panic!("request aborted");
        }));
        assert!(result.is_err());
        assert!(!host.parse_cache.has(&key));
        assert!(host.acquire_existing_source_file(key).is_none());
        session.close();
    });
}

#[test]
fn source_file_lease_owns_text_tree_and_diagnostics_across_scratch_scopes() {
    tsrs_compiler::with_session(|db| {
        use tsrs_core::arena::{Region, current_region};
        let session = setup(db, &[]);
        let host = session.snapshot_host();
        let root = Region::new(4096);
        let base = root.enter();
        let caller = Region::new_scratch(4096);
        let scope = caller.enter_scratch();
        let options = tsrs_ast::SourceFileParseOptions {
            file_name: "/nested.ts".to_string(),
            path: Path::from("/nested.ts"),
            ..Default::default()
        };
        let text = "export const value = ;";
        let lease = host.acquire_source_file(options, text, tsrs_core::ScriptKind::TS);
        assert!(current_region().unwrap().ptr_eq(&caller));
        let key = lease.key().clone();
        let file = lease.source_file();
        let saved = caller.weak();
        assert!(db.local().contains(file.text().as_ptr().addr()));
        drop(scope);
        drop(caller);
        drop(base);
        drop(root);
        assert!(saved.upgrade().is_none());
        let again = host.acquire_existing_source_file(key.clone()).unwrap();
        assert!(std::ptr::eq(file.text(), again.source_file().text()));
        assert_eq!(file.text(), text);
        assert_eq!(file.node(1).unwrap().kind(), tsrs_ast::Kind::SourceFile);
        assert!(file.diagnostic_codes().eq([1109]));
        drop(lease);
        assert!(again.source_file().diagnostic_codes().eq([1109]));
        drop(again);
        assert!(host.acquire_existing_source_file(key).is_none());
        session.close();
    });
}

// snapshot_test.go:154
#[test]
fn failed_api_update_preserves_flushed_host_changes() {
    tsrs_compiler::with_session(|db| {
        let session = setup(db, &[("/a.ts", "export const a = 1;")]);

        let base_snapshot = session.snapshot();
        session.pending_file_changes.lock().unwrap().push(FileChange {
            kind: FileChangeKind::WatchChange,
            uri: lsproto::DocumentUri("file:///a.ts".to_string()),
            ..Default::default()
        });
        let failed_snapshot = session.api_update(
            db,
            &Context::background(),
            &FileChangeSummary::default(),
            Some(Arc::new(APISnapshotRequest {
                remove_programs: Some(new_set_from_items([new_synthetic_project_id(1)])),
                ..Default::default()
            })),
        );

        let err = failed_snapshot.err().expect("APIUpdate should fail");
        assert!(err.message.contains("synthetic program not found for removal"), "{}", err.message);
        assert!(!Arc::ptr_eq(&session.snapshot(), &base_snapshot));
        session.close();
    });
}

fn uri(s: &str) -> lsproto::DocumentUri {
    lsproto::DocumentUri(s.to_string())
}

fn same_program<'db>(a: &Project<'db>, b: &Project<'db>) -> bool {
    std::ptr::eq(a.program.as_deref().unwrap(), b.program.as_deref().unwrap())
}

// The body of the idle cache clean timer (session.go scheduleIdleCacheClean).
fn clean_idle<'db>(db: tsrs_compiler::ProgramDb<'db>, session: &Session<'db>, ctx: &Context) {
    let _update = session.snapshot_update_mu.lock().unwrap();
    session.cancel_scheduled_snapshot_update();
    let (file_changes, overlays, ata_changes, new_config) = session.flush_changes(ctx);
    let mut change = SnapshotChange::default();
    change.reason = UpdateReason::IdleCleanDiskCache;
    change.file_changes = file_changes;
    change.ata_changes = ata_changes;
    change.new_config = new_config;
    change.clean_file_cache = true;
    session.update_snapshot(db, ctx, overlays, change);
}

fn idle_clean_disk_cache_change<'db>() -> SnapshotChange<'db> {
    let mut change = SnapshotChange::default();
    change.reason = UpdateReason::IdleCleanDiskCache;
    change.clean_file_cache = true;
    change
}

// snapshot_test.go:244
#[test]
fn idle_cleanup_releases_unused_configured_projects() {
    tsrs_compiler::with_session(|db| {
        const P1_INDEX: &str = "export const a = 1;";
        const P2_INDEX: &str = "export const b = 2;";
        let session = setup(
            db,
            &[
                ("/p1/tsconfig.json", r#"{"extends":"./base.json","files":["index.ts"]}"#),
                ("/p1/base.json", r#"{"compilerOptions":{"noLib":true}}"#),
                ("/p1/index.ts", P1_INDEX),
                ("/p2/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["index.ts"]}"#),
                ("/p2/index.ts", P2_INDEX),
            ],
        );
        let ctx = Context::background();
        let uri1 = uri("file:///p1/index.ts");
        let uri2 = uri("file:///p2/index.ts");
        let p1_config = Path::from("/p1/tsconfig.json");
        let p2_config = Path::from("/p2/tsconfig.json");
        session.did_open_file(
            db,
            &ctx,
            uri1.clone(),
            1,
            P1_INDEX.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.did_open_file(
            db,
            &ctx,
            uri2.clone(),
            1,
            P2_INDEX.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.wait_for_background_tasks();
        let snapshot = session.snapshot();
        let project1 = snapshot.project_collection.configured_project(&p1_config).unwrap();
        let project2 = snapshot.project_collection.configured_project(&p2_config).unwrap();
        let file1 = project1.program.as_deref().unwrap().get_source_file("/p1/index.ts").unwrap();
        let key1 = parse_cache_key_for_file(file1);
        assert!(session.snapshot_host().parse_cache.has(&key1));

        session.did_close_file(db, &ctx, uri1.clone());
        session.wait_for_background_tasks();
        let closed_project1 =
            session.snapshot().project_collection.configured_project(&p1_config).unwrap();
        assert!(same_program(&closed_project1, &project1));

        // Reopening during the grace period should reuse the program.
        session.did_open_file(
            db,
            &ctx,
            uri1.clone(),
            1,
            P1_INDEX.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let reopened_project1 =
            session.snapshot().project_collection.configured_project(&p1_config).unwrap();
        assert!(same_program(&reopened_project1, &project1));
        session.did_close_file(db, &ctx, uri1.clone());
        session.wait_for_background_tasks();

        let retained_snapshot = session.snapshot();
        session.snapshot_host().retain_snapshot(&retained_snapshot);
        clean_idle(db, &session, &ctx);
        session.wait_for_background_tasks();
        let snapshot = session.snapshot();
        assert!(snapshot.project_collection.configured_project(&p1_config).is_none());
        assert!(snapshot.config_file_registry.get_config(&p1_config).is_none());
        assert!(snapshot.fs.cache_files.get(&Path::from("/p1/index.ts")).is_none());
        let retained_project2 = snapshot.project_collection.configured_project(&p2_config).unwrap();
        assert!(same_program(&retained_project2, &project2));
        assert!(
            session.snapshot_host().parse_cache.has(&key1),
            "an in-flight snapshot must keep its source files alive"
        );
        retained_snapshot.deref();
        assert!(!session.snapshot_host().parse_cache.has(&key1));
        assert!(
            session
                .snapshot_host()
                .extended_config_cache
                .entries
                .load(&Path::from("/p1/base.json"))
                .is_none()
        );
        assert_eq!(session.snapshot_host().program_counter.len(), 1);

        session.did_close_file(db, &ctx, uri2);
        clean_idle(db, &session, &ctx);
        session.wait_for_background_tasks();
        assert_eq!(session.snapshot().project_collection.projects().len(), 0);
        assert!(session.snapshot().config_file_registry.get_config(&p2_config).is_none());
        assert_eq!(session.snapshot().fs.cache_files.len(), 0);
        assert_eq!(session.snapshot_host().program_counter.len(), 0);

        session.did_open_file(
            db,
            &ctx,
            uri1,
            2,
            P1_INDEX.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        assert!(session.snapshot().project_collection.configured_project(&p1_config).is_some());
        session.close();
    });
}

// Not in Go, where the collector frees what nothing reaches. A snapshot build freezes the compiler host of each
// project it rebuilds, and the host keeps the build's file-system builder as long as the program lives: the builder
// must not keep a file that the same build dropped from the cache.
#[test]
fn rebuilt_project_host_does_not_keep_files_its_build_swept_from_the_cache() {
    tsrs_compiler::with_session(|db| {
        const INDEX: &str = "import \"./old\";";
        const SECOND: &str = "export const second = 2;";
        let old = "export const old = 1;\n".repeat(64);
        let session = setup(
            db,
            &[
                (
                    "/b/tsconfig.json",
                    r#"{"compilerOptions":{"noLib":true},"files":["index.ts","second.ts"]}"#,
                ),
                ("/b/index.ts", INDEX),
                ("/b/second.ts", SECOND),
                ("/b/old.ts", &old),
            ],
        );
        let ctx = Context::background();
        let index = uri("file:///b/index.ts");
        let old_path = Path::from("/b/old.ts");
        session.did_open_file(
            db,
            &ctx,
            index.clone(),
            1,
            INDEX.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.wait_for_background_tasks();
        let cached_old = Arc::downgrade(
            session
                .snapshot()
                .fs
                .cache_files
                .get(&old_path)
                .expect("old.ts is read from disk")
                .arc(),
        );

        // One snapshot: the edit drops old.ts from b's program, and opening second.ts rebuilds b and sweeps the cache.
        session.did_change_file(
            db,
            &ctx,
            index,
            2,
            vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                    text: "export {};".to_string(),
                }),
                ..Default::default()
            }],
        );
        session.did_open_file(
            db,
            &ctx,
            uri("file:///b/second.ts"),
            1,
            SECOND.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.wait_for_background_tasks();

        let snapshot = session.snapshot();
        let project = snapshot
            .project_collection
            .configured_project(&Path::from("/b/tsconfig.json"))
            .unwrap();
        assert!(project.program.as_deref().unwrap().get_source_file("/b/old.ts").is_none());
        assert!(snapshot.fs.cache_files.get(&old_path).is_none(), "the rebuild sweeps old.ts");
        assert!(
            cached_old.upgrade().is_none(),
            "the rebuilt project's compiler host must not keep the swept old.ts"
        );
        drop(project);
        session.close();
    });
}

// snapshot_test.go:327
#[test]
fn idle_cleanup_retains_api_projects_and_files() {
    tsrs_compiler::with_session(|db| {
        for open_project in [false, true] {
            let session = setup(
                db,
                &[
                    (
                        "/p1/tsconfig.json",
                        r#"{"compilerOptions":{"noLib":true},"files":["index.ts"]}"#,
                    ),
                    ("/p1/index.ts", "export const a = 1;"),
                ],
            );
            let mut request = APISnapshotRequest::default();
            if open_project {
                request.open_projects = Some(new_set_from_items(["/p1/tsconfig.json".to_string()]));
            } else {
                request.open_files = Some(
                    std::iter::once((Path::from("/p1/index.ts"), "/p1/index.ts".to_string()))
                        .collect(),
                );
            }
            let snapshot = session
                .api_update(
                    db,
                    &Context::background(),
                    &FileChangeSummary::default(),
                    Some(Arc::new(request)),
                )
                .unwrap();
            snapshot.deref();
            session.wait_for_background_tasks();
            let p1_config = Path::from("/p1/tsconfig.json");
            let project =
                session.snapshot().project_collection.configured_project(&p1_config).unwrap();
            session.update_snapshot(
                db,
                &Context::background(),
                session.snapshot().overlays(),
                idle_clean_disk_cache_change(),
            );
            let retained =
                session.snapshot().project_collection.configured_project(&p1_config).unwrap();
            assert!(Shared::ptr_eq(&retained, &project), "openProject={open_project}");
            session.close();
        }
    });
}

// snapshot_test.go:360
#[test]
fn idle_cleanup_retains_referenced_projects() {
    tsrs_compiler::with_session(|db| {
        const APP_INDEX: &str = r#"import { value } from "../lib"; export { value };"#;
        const LIB_INDEX: &str = "export const value = 1;";
        let session = setup(
            db,
            &[
                (
                    "/app/tsconfig.json",
                    r#"{"compilerOptions":{"noLib":true},"files":["index.ts"],"references":[{"path":"../lib"}]}"#,
                ),
                ("/app/index.ts", APP_INDEX),
                (
                    "/lib/tsconfig.json",
                    r#"{"compilerOptions":{"noLib":true,"composite":true},"files":["index.ts"]}"#,
                ),
                ("/lib/index.ts", LIB_INDEX),
            ],
        );
        let ctx = Context::background();
        let app_uri = uri("file:///app/index.ts");
        let lib_uri = uri("file:///lib/index.ts");
        let app_config = Path::from("/app/tsconfig.json");
        let lib_config = Path::from("/lib/tsconfig.json");
        session.did_open_file(
            db,
            &ctx,
            lib_uri.clone(),
            1,
            LIB_INDEX.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.did_open_file(
            db,
            &ctx,
            app_uri,
            1,
            APP_INDEX.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.wait_for_background_tasks();
        let app_project =
            session.snapshot().project_collection.configured_project(&app_config).unwrap();
        let lib_project =
            session.snapshot().project_collection.configured_project(&lib_config).unwrap();
        session.did_close_file(db, &ctx, lib_uri);
        session.wait_for_background_tasks();
        session.update_snapshot(
            db,
            &ctx,
            session.snapshot().overlays(),
            idle_clean_disk_cache_change(),
        );
        assert!(Shared::ptr_eq(
            &session.snapshot().project_collection.configured_project(&app_config).unwrap(),
            &app_project
        ));
        assert!(Shared::ptr_eq(
            &session.snapshot().project_collection.configured_project(&lib_config).unwrap(),
            &lib_project
        ));
        assert!(session.snapshot().config_file_registry.get_config(&lib_config).is_some());
        session.close();
    });
}

#[test]
fn bundled_file_leases_share_only_the_original_library_text() {
    let name = "bundled:///libs/lib.es5.d.ts";
    let bundled = tsrs_vfs::bundled::embedded_file(name);
    assert_eq!(bundled.is_some(), tsrs_vfs::bundled::EMBEDDED);
    tsrs_compiler::with_session(|db| {
        let session = setup(db, &[]);
        let host = session.snapshot_host();
        let options = tsrs_ast::SourceFileParseOptions {
            file_name: name.to_string(),
            path: Path::from(name),
            ..Default::default()
        };
        let text = bundled.unwrap_or("declare const original: number;");
        let original = host.acquire_source_file(options.clone(), text, tsrs_core::ScriptKind::TS);
        if bundled.is_some() {
            assert!(std::ptr::eq(original.source_file().text(), text));
        }
        let changed = String::from("declare const overrideText: string;");
        let edited = host.acquire_source_file(options, &changed, tsrs_core::ScriptKind::TS);
        assert!(!std::ptr::eq(edited.source_file().text(), changed.as_str()));
        drop(changed);
        assert_eq!(edited.source_file().text(), "declare const overrideText: string;");
        assert_eq!(original.source_file().text(), text);
        drop((edited, original));
        session.close();
    });
}

#[test]
fn bundled_members_reopen_with_the_same_nodes_and_bind_diagnostics() {
    // Installing the parser and binder hooks affects the process.
    const NAME: &str =
        "snapshot_test::bundled_members_reopen_with_the_same_nodes_and_bind_diagnostics";
    const CHILD: &str = "TSRS_ISOLATED_TEST";
    if std::env::var_os(CHILD).is_none_or(|v| v != NAME) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(CHILD, NAME)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    if !bundled::EMBEDDED {
        return;
    }
    let fs = bundled::wrap_fs(vfstest::from_map(
        std::iter::empty::<(String, vfstest::MapFile)>(),
        false,
    ));
    let base = bundled::lib_path();
    let files = fs.get_accessible_entries(&base).files;
    tsrs_binder::enable_lazy_dts();
    let mut deferred = 0;
    for name in files {
        let path = format!("{base}/{name}");
        let source = bundled::embedded_file(&path).unwrap();
        let db = &tsrs_ast::FileStorage::new(16384);
        let opts = tsrs_ast::SourceFileParseOptions {
            path: Path::from(path.as_str()),
            file_name: path,
            ..Default::default()
        };
        let eager = tsrs_parser::parse_source_file_embedded(
            db,
            opts.clone(),
            source,
            tsrs_core::ScriptKind::TS,
        );
        let plan = tsrs_parser::BundledDeclarations::new(opts, source, tsrs_core::ScriptKind::TS);
        assert!(eager.lazy_lists().is_empty(), "{name}");
        tsrs_binder::bind_source_file(eager);
        // The second parse reuses the decisions after the first graph is gone.
        let mut count = None;
        for _ in 0..2 {
            let other = &tsrs_ast::FileStorage::new(16384);
            let lazy = plan.parse(other);
            assert_eq!(
                *count.get_or_insert(lazy.lazy_lists().len()),
                lazy.lazy_lists().len(),
                "{name}"
            );
            assert!(plan.deferred_nodes() < lazy.node_count.get(), "{name}");
            if !lazy.lazy_lists().is_empty() {
                assert!(plan.deferred_nodes() > 0, "{name}");
            }
            deferred += lazy.lazy_lists().len();
            tsrs_binder::bind_source_file(lazy);
            // All deferred library lists must be free of binding errors.
            assert!(eager.bind_diagnostics().is_empty(), "{name}");
            assert!(lazy.bind_diagnostics().is_empty(), "{name}");
            assert_eq!(eager.diagnostics().len(), lazy.diagnostics().len(), "{name}");
            assert_eq!(eager.node_count.get(), lazy.node_count.get(), "{name}");
            assert_eq!(eager.identifier_count.get(), lazy.identifier_count.get(), "{name}");
            assert_eq!(eager.text_count.get(), lazy.text_count.get(), "{name}");

            let mut stack = vec![(eager.as_node(), lazy.as_node())];
            while let Some((left, right)) = stack.pop() {
                assert_eq!(left.kind(), right.kind(), "{name}");
                assert_eq!(left.flags(), right.flags(), "{name}");
                assert_eq!(left.loc(), right.loc(), "{name}");
                assert_eq!(
                    left.parent().map(|n| n.loc()),
                    right.parent().map(|n| n.loc()),
                    "{name}"
                );
                let a = left.iter_children();
                let b = right.iter_children();
                assert_eq!(a.len(), b.len(), "{name}");
                stack.extend(a.into_iter().zip(b));
            }
        }
    }
    assert!(deferred > 0);
}
