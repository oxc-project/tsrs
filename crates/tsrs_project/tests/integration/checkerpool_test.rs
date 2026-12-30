// Go's tests run the pool under `testing/synctest` (fake time); these use real time with short timeouts.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tsrs_core::arena::Region;

use tsrs_compiler::Program;
use tsrs_core::context::{CheckerLifetime, Context, with_checker_lifetime, with_request_id};
use tsrs_core::tspath::Path;
use tsrs_lsproto as lsproto;
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_project::checkerpool::*;
use tsrs_project::dirty::Shared;
use tsrs_project::logging::new_test_logger;
use tsrs_project::project::Project;
use tsrs_project::session::{Session, SessionInit, SessionOptions, new_session};

fn ctx_with(request_id: &str, lifetime: CheckerLifetime) -> Context {
    with_checker_lifetime(&with_request_id(&Context::background(), request_id), lifetime)
}

// Keep the project that owns this pool's program even if the session replaces its snapshot.
struct SessionPool<'db>(Shared<Project<'db>>);

impl<'db> std::ops::Deref for SessionPool<'db> {
    type Target = CheckerPoolImpl<'db>;
    fn deref(&self) -> &CheckerPoolImpl<'db> {
        self.0.checker_pool.as_deref().expect("expected checker pool")
    }
}

// checkerpool_test.go:20
fn setup_checker_pool_session(
    db: tsrs_compiler::ProgramDb<'_>,
    opts: CheckerPoolOptions,
) -> (Arc<Session<'_>>, SessionPool<'_>) {
    let files = [
        ("/src/tsconfig.json", r#"{ "compilerOptions": { "noLib": true } }"#),
        ("/src/index.ts", "export const x: number = 1;"),
    ];
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(vfstest::from_map(files, false)));
    let session = new_session(
        db,
        &SessionInit {
            background_ctx: Context::background(),
            options: Arc::new(SessionOptions {
                current_directory: "/".to_string(),
                default_library_path: bundled::lib_path(),
                position_encoding: lsproto::PositionEncodingKind::UTF8,
                watch_enabled: false,
                logging_enabled: true,
                checker_pool_options: opts,
                ..Default::default()
            }),
            fs,
            client: None,
            logger: Some(new_test_logger()),
            npm_executor: None,
            spawner: None,
            content_mapper_logger: None,
            parse_cache: None,
            content_mapped_parse_cache: None,
        },
    );
    session.did_open_file(
        db,
        &Context::background(),
        lsproto::DocumentUri("file:///src/index.ts".to_string()),
        1,
        "export const x: number = 1;".to_string(),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );

    let snapshot = session.snapshot();
    let project = snapshot
        .project_collection
        .configured_project(&Path::from("/src/tsconfig.json"))
        .expect("expected configured project");
    (session, SessionPool(project))
}

fn program_of<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    session: &Session<'db>,
) -> std::sync::Arc<Program<'db>> {
    session
        .get_language_service(
            db,
            &Context::background(),
            &lsproto::DocumentUri("file:///src/index.ts".to_string()),
        )
        .unwrap()
        .get_program()
        .to_arc()
}

// checkerpool_test.go:55
fn new_test_checker_pool<'db>(
    program: &Program<'db>,
    opts: CheckerPoolOptions,
) -> Arc<CheckerPoolImpl<'db>> {
    new_checker_pool(opts, program, Some(Box::new(|_: &str| {})))
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

// checkerpool_test.go:59
#[test]
fn checker_pool_diagnostics_routing() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );

        // Diagnostics requests should get checker at index 0.
        let c = pool.get_checker(&ctx_with("diag-req-1", CheckerLifetime::Diagnostics), None);
        assert_eq!(
            pool.checker_id(0),
            Some(c.owner_id()),
            "diagnostics should use checker index 0"
        );
        drop(c);
    });
}

// checkerpool_test.go:72
#[test]
fn checker_pool_query_routing() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );

        // Query requests should get a checker at index > 0.
        let c = pool.get_checker(&ctx_with("query-req-1", CheckerLifetime::Temporary), None);

        // Verify it's not the diagnostics checker slot.
        assert_ne!(pool.checker_id(0), Some(c.owner_id()), "query should not use checker index 0");
    });
}

// checkerpool_test.go:87
#[test]
fn checker_pool_request_affinity() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );

        let (ctx, cancel) = Context::background().with_cancel();
        let ctx = with_checker_lifetime(
            &with_request_id(&ctx, "req-affinity"),
            CheckerLifetime::Temporary,
        );

        // First call acquires.
        let c1 = pool.get_checker(&ctx, None);
        let p1 = c1.owner_id();
        drop(c1);

        // After release, same request should still get the same checker (cross-release affinity).
        let c2 = pool.get_checker(&ctx, None);
        assert_eq!(
            p1,
            c2.owner_id(),
            "same request ID should return the same checker after release"
        );
        drop(c2);
        cancel.call();
    });
}

// checkerpool_test.go:108
#[test]
fn checker_pool_same_request_contention() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, ..Default::default() },
        );
        let program = program_of(db, &session);
        for lifetime in
            [CheckerLifetime::Diagnostics, CheckerLifetime::Temporary, CheckerLifetime::API]
        {
            let pool = new_test_checker_pool(
                &program,
                CheckerPoolOptions { max_checkers: 2, ..Default::default() },
            );
            let (ctx, cancel) = Context::background().with_cancel();
            let ctx = with_checker_lifetime(&with_request_id(&ctx, "same-request"), lifetime);

            let c1 = pool.get_checker(&ctx, None);
            let p1 = c1.owner_id();
            let acquired = Arc::new(AtomicBool::new(false));
            std::thread::scope(|s| {
                let (pool, ctx, acquired2) = (&pool, &ctx, std::sync::Arc::clone(&acquired));
                s.spawn(move || {
                    let c2 = pool.get_checker(ctx, None);
                    assert_eq!(p1, c2.owner_id());
                    acquired2.store(true, Ordering::SeqCst);
                });
                std::thread::sleep(Duration::from_millis(100));
                assert!(
                    !acquired.load(Ordering::SeqCst),
                    "the request ID must not bypass exclusive acquisition"
                );
                drop(c1);
            });
            assert!(
                acquired.load(Ordering::SeqCst),
                "waiting acquisition should finish after release"
            );
            cancel.call();
        }
    });
}

// checkerpool_test.go:150
#[test]
fn checker_pool_same_request_concurrent_queries() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 3, ..Default::default() },
        );
        let (ctx, cancel) = Context::background().with_cancel();
        let ctx = with_request_id(&ctx, "same-request");

        let c1 = pool.get_checker(&ctx, None);
        let c2 = pool.get_checker(&ctx, None);
        assert_ne!(
            c1.owner_id(),
            c2.owner_id(),
            "overlapping acquisitions must use different checkers"
        );
        assert_eq!(pool.query_sem_used(), 2, "each acquisition must hold its own slot");
        let first_id = c1.owner_id();
        let index = pool.test_state(|st| st.request_associations["same-request"]);
        assert_eq!(pool.checker_id(index), Some(first_id));
        drop(c1);
        let c3 = pool.get_checker(&ctx, None);
        assert_eq!(c3.owner_id(), first_id, "the first slot kept its request affinity");
        assert_ne!(c3.owner_id(), c2.owner_id());
        drop(c3);
        drop(c2);
        assert_eq!(pool.query_sem_used(), 0);
        cancel.call();
    });
}

// checkerpool_test.go:165
#[test]
fn checker_pool_idle_cleanup() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: Duration::from_millis(200) },
        );

        // Create a checker via a diagnostics request.
        drop(pool.get_checker(&ctx_with("diag-cleanup", CheckerLifetime::Diagnostics), None));
        // Create a query checker as well.
        drop(pool.get_checker(&ctx_with("query-cleanup", CheckerLifetime::Temporary), None));

        // Both checkers should exist.
        let query_idx = pool.test_state(|st| {
            assert!(st.checkers[0], "diagnostics checker should exist");
            (1..st.checkers.len()).find(|&i| st.checkers[i]).expect("query checker should exist")
        });

        // Advance past idle timeout.
        std::thread::sleep(Duration::from_millis(800));

        // After cleanup, both checkers should be disposed.
        pool.test_state(|st| {
            assert!(!st.checkers[0], "diagnostics checker should be disposed after idle timeout");
            assert!(!st.checkers[query_idx], "query checker should be disposed after idle timeout");
        });
    });
}

// checkerpool_test.go:217
#[test]
fn checker_pool_file_association_cleanup() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let source_file = program.get_source_file("/src/index.ts").unwrap();
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: Duration::from_millis(200) },
        );

        // Create a query checker with file affinity.
        drop(pool.get_checker(
            &ctx_with("file-assoc-req", CheckerLifetime::Temporary),
            Some(source_file),
        ));

        // File association should exist.
        assert!(
            pool.test_state(|st| st.file_associations.contains_key(&source_file)),
            "file should have a checker association"
        );

        // Advance past idle timeout.
        std::thread::sleep(Duration::from_millis(800));

        // File association should be cleared.
        assert!(
            !pool.test_state(|st| st.file_associations.contains_key(&source_file)),
            "file association should be cleared after checker disposal"
        );
    });
}

// checkerpool_test.go:254
#[test]
fn checker_pool_min_checkers() {
    tsrs_compiler::with_session(|db| {
        // Requesting maxCheckers=1 should be clamped to 2.
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 1, idle_timeout: secs(10) },
        );
        assert_eq!(pool.opts().max_checkers, 2);
        assert_eq!(pool.test_state(|st| st.checkers.len()), 2);
    });
}

// checkerpool_test.go:262
#[test]
fn checker_pool_default_idle_timeout() {
    tsrs_compiler::with_session(|db| {
        // Zero idle timeout should default to 30s.
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, ..Default::default() },
        );
        assert_eq!(pool.opts().idle_timeout, secs(30));
    });
}

// checkerpool_test.go:353
#[test]
fn checker_pool_canceled_checker_disposal() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let source_file = program.get_source_file("/src/index.ts").expect("source file");
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        // Acquire a query checker and cancel it.
        let mut c = pool.get_checker(&ctx_with("cancel-test", CheckerLifetime::Temporary), None);
        let p = c.owner_id();

        let (canceled_ctx, cancel) = Context::background().with_cancel();
        cancel.call();
        c.get_diagnostics_exported(&canceled_ctx, source_file);
        assert!(c.was_canceled());

        // Release should dispose the canceled checker.
        drop(c);

        // Next request should get a fresh checker.
        let c2 = pool.get_checker(&ctx_with("after-cancel", CheckerLifetime::Temporary), None);
        assert_ne!(c2.owner_id(), p, "should get a new checker, not the canceled one");
    });
}

// checkerpool_test.go:389
#[test]
fn checker_pool_request_association_cleanup_on_disposal() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(5) },
        );

        // Create a query checker with a request association.
        let (req_ctx, req_cancel) = Context::background().with_cancel();
        let ctx = with_checker_lifetime(
            &with_request_id(&req_ctx, "assoc-cleanup-req"),
            CheckerLifetime::Temporary,
        );
        let mut c = pool.get_checker(&ctx, None);

        // Cancel the checker to trigger disposal on release.
        let (canceled_ctx, cancel) = Context::background().with_cancel();
        cancel.call();
        let source_file = program.get_source_file("/src/index.ts").expect("source file");
        c.get_diagnostics_exported(&canceled_ctx, source_file);
        assert!(c.was_canceled());

        drop(c);

        // Request association should be cleared after checker disposal.
        assert!(
            !pool.test_state(|st| st.request_associations.contains_key("assoc-cleanup-req")),
            "request association should be cleared after checker disposal"
        );
        req_cancel.call();
    });
}

// checkerpool_test.go:425
#[test]
fn checker_pool_request_association_cleanup_on_context_done() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        // Create a cancellable context to simulate request lifecycle.
        let (req_ctx, req_cancel) = Context::background().with_cancel();
        let ctx = with_checker_lifetime(
            &with_request_id(&req_ctx, "ctx-cleanup-req"),
            CheckerLifetime::Temporary,
        );

        drop(pool.get_checker(&ctx, None));

        // Association should still exist after release.
        assert!(
            pool.test_state(|st| st.request_associations.contains_key("ctx-cleanup-req")),
            "request association should persist after release"
        );

        // Cancel the request context — association should be cleaned up.
        req_cancel.call();
        std::thread::sleep(Duration::from_millis(100));

        assert!(
            !pool.test_state(|st| st.request_associations.contains_key("ctx-cleanup-req")),
            "request association should be cleaned up after context cancellation"
        );
    });
}

// checkerpool_test.go:592
#[test]
fn checker_pool_no_request_id() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );

        // Calls without a request ID should still work (e.g., callhierarchy uses context.Background()).
        let ctx = Context::background();
        drop(pool.get_checker(&ctx, None));
        drop(pool.get_checker(&ctx, None));
        // Without request ID, no affinity guarantee — just verify it doesn't crash.
    });
}

// checkerpool_test.go:610
#[test]
fn checker_pool_diagnostics_cross_release_affinity() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        let (req_ctx, req_cancel) = Context::background().with_cancel();
        let ctx = with_checker_lifetime(
            &with_request_id(&req_ctx, "diag-affinity"),
            CheckerLifetime::Diagnostics,
        );

        let c1 = pool.get_checker(&ctx, None);
        let p1 = c1.owner_id();
        assert_eq!(pool.checker_id(0), Some(p1), "should be the diagnostics checker");
        drop(c1);

        // Same request reacquiring diagnostics should get the same checker.
        let c2 = pool.get_checker(&ctx, None);
        assert_eq!(
            c2.owner_id(),
            p1,
            "same diagnostics request should get the same checker after release"
        );
        drop(c2);
        req_cancel.call();
    });
}

// checkerpool_test.go:746
#[test]
fn checker_pool_discard_still_functional() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );
        pool.discard();

        // Pool should still work — GetChecker should create a fresh checker.
        let c = pool.get_checker(&ctx_with("post-obs", CheckerLifetime::Temporary), None);
        let p = c.owner_id();

        // Find the slot.
        let idx = (1..4).find(|&i| pool.checker_id(i) == Some(p)).unwrap_or(0);
        assert!(idx > 0, "checker should be in a query slot");

        // Release — checker should persist on discarded pool (no cleanup timer).
        drop(c);
        assert_eq!(
            pool.checker_id(idx),
            Some(p),
            "checker should persist after release on discarded pool"
        );

        // Re-acquire — should get the same checker back.
        let c2 = pool.get_checker(&ctx_with("post-obs-2", CheckerLifetime::Temporary), None);
        assert_eq!(c2.owner_id(), p, "should get the same checker on discarded pool");
    });
}

// checkerpool_test.go:792
#[test]
fn checker_pool_diagnostics_checker_stable_identity() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        let c1 = pool.get_checker(&ctx_with("diag-stable-1", CheckerLifetime::Diagnostics), None);
        let p1 = c1.owner_id();
        drop(c1);

        // Re-acquire before idle timeout — should be the same instance.
        let c2 = pool.get_checker(&ctx_with("diag-stable-2", CheckerLifetime::Diagnostics), None);
        assert_eq!(
            c2.owner_id(),
            p1,
            "diagnostics checker should be the same instance before idle timeout"
        );
    });
}

// checkerpool_test.go:819
#[test]
fn checker_pool_diagnostics_checker_survives_discard() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        let c = pool.get_checker(&ctx_with("diag-discard", CheckerLifetime::Diagnostics), None);
        let p = c.owner_id();
        drop(c);

        pool.discard();

        // Diagnostics checker should survive Discard.
        assert_eq!(pool.checker_id(0), Some(p), "diagnostics checker should survive Discard");

        // Should still be acquirable and be the same instance.
        let c2 = pool.get_checker(&ctx_with("diag-discard-2", CheckerLifetime::Diagnostics), None);
        assert_eq!(c2.owner_id(), p, "diagnostics checker identity should be stable after Discard");
    });
}

// checkerpool_test.go:853
#[test]
fn checker_pool_diagnostics_checker_independent_from_query() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        let diag_c = pool.get_checker(&ctx_with("diag-indep", CheckerLifetime::Diagnostics), None);
        let query_c = pool.get_checker(&ctx_with("query-indep", CheckerLifetime::Temporary), None);

        // They should be different checker instances.
        assert_ne!(
            diag_c.owner_id(),
            query_c.owner_id(),
            "diagnostics and query checkers should be different"
        );
    });
}

// checkerpool_test.go:880
#[test]
fn checker_pool_api_checker_stable_identity() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: Duration::from_millis(100) },
        );

        let ctx = with_checker_lifetime(&Context::background(), CheckerLifetime::API);
        let c1 = pool.get_checker(&ctx, None);
        let p1 = c1.owner_id();
        drop(c1);

        let c2 = pool.get_checker(&ctx, None);
        assert_eq!(c2.owner_id(), p1, "API checker should be the same instance");
        drop(c2);

        // Should survive idle timeout.
        std::thread::sleep(Duration::from_millis(400));

        let c3 = pool.get_checker(&ctx, None);
        assert_eq!(c3.owner_id(), p1, "API checker should survive idle timeout");
    });
}

// checkerpool_test.go:908
#[test]
fn checker_pool_api_checker_survives_discard() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        let ctx = with_checker_lifetime(&Context::background(), CheckerLifetime::API);
        let c = pool.get_checker(&ctx, None);
        let p = c.owner_id();
        drop(c);

        pool.discard();

        assert_eq!(pool.persistent_id(), Some(p), "API checker should survive Discard");

        let c2 = pool.get_checker(&ctx, None);
        assert_eq!(c2.owner_id(), p, "API checker identity should be stable after Discard");
    });
}

// checkerpool_test.go:935
#[test]
fn checker_pool_all_three_independent() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        let ded_c = pool.get_checker(&ctx_with("ded-req", CheckerLifetime::Diagnostics), None);
        let tmp_c = pool.get_checker(&ctx_with("tmp-req", CheckerLifetime::Temporary), None);
        let per_c = pool.get_checker(
            &with_checker_lifetime(&Context::background(), CheckerLifetime::API),
            None,
        );

        assert_ne!(
            ded_c.owner_id(),
            tmp_c.owner_id(),
            "diagnostics and temporary should be different"
        );
        assert_ne!(ded_c.owner_id(), per_c.owner_id(), "diagnostics and API should be different");
        assert_ne!(tmp_c.owner_id(), per_c.owner_id(), "temporary and API should be different");
    });
}

// checkerpool_test.go:965
#[test]
fn checker_pool_file_affinity() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let source_file = program.get_source_file("/src/index.ts").unwrap();
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        // First query with a file should create a checker and associate it.
        let c1 = pool
            .get_checker(&ctx_with("file-aff-1", CheckerLifetime::Temporary), Some(source_file));
        let p1 = c1.owner_id();
        drop(c1);

        // Second query with the same file (different request) should get the same checker via file affinity.
        let c2 = pool
            .get_checker(&ctx_with("file-aff-2", CheckerLifetime::Temporary), Some(source_file));
        assert_eq!(c2.owner_id(), p1, "same file should return the same checker via file affinity");
    });
}

// checkerpool_test.go:1078
#[test]
fn checker_pool_default_max_checkers() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(db, CheckerPoolOptions::default());
        assert_eq!(pool.opts().max_checkers, 4);
    });
}

// checkerpool_test.go:1151
#[test]
fn checker_pool_discard_idempotent() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );
        drop(pool.get_checker(&ctx_with("idem", CheckerLifetime::Temporary), None));
        pool.discard();
        pool.discard();
        pool.test_state(|st| {
            assert!(st.discarded);
            assert!(!st.has_cleanup_timer, "discarded pool should have no cleanup timer");
        });
    });
}

// checkerpool_test.go:1194
#[test]
fn checker_pool_get_global_diagnostics_empty() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        assert_eq!(pool.get_global_diagnostics(), [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]);
    });
}

// checkerpool_test.go:1235
#[test]
fn checker_pool_api_checker_disposed_on_cancel() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let source_file = program.get_source_file("/src/index.ts").expect("source file");
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        let ctx = with_checker_lifetime(&Context::background(), CheckerLifetime::API);
        let mut c = pool.get_checker(&ctx, None);
        let p = c.owner_id();

        // Cancel the API checker.
        let (canceled_ctx, cancel) = Context::background().with_cancel();
        cancel.call();
        c.get_diagnostics_exported(&canceled_ctx, source_file);
        assert!(c.was_canceled());

        // Releasing a canceled API checker must drop it so it isn't reused.
        drop(c);

        assert!(
            !pool.test_state(|st| st.persistent),
            "canceled API checker should be dropped on release"
        );

        // Next API acquisition gets a fresh, usable checker rather than panicking.
        let c2 = pool.get_checker(&ctx, None);
        assert_ne!(c2.owner_id(), p, "should get a fresh API checker after cancellation");
    });
}

// checkerpool_test.go:1272
#[test]
fn checker_pool_non_cancelable_context_no_affinity() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(10) },
        );
        let pool = new_test_checker_pool(
            &program_of(db, &session),
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        // A context that can never be canceled must not record request affinity.
        drop(pool.get_checker(&ctx_with("never-canceled", CheckerLifetime::Temporary), None));
        drop(pool.get_checker(&ctx_with("never-canceled", CheckerLifetime::Diagnostics), None));
        assert!(pool.test_state(|st| st.request_associations.is_empty()));
    });
}

#[test]
fn request_lease_outlives_the_last_pool_owner() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(db, CheckerPoolOptions::default());
        let program = program_of(db, &session);
        let pool = new_test_checker_pool(&program, CheckerPoolOptions::default());
        let ctx = with_checker_data_lease(&ctx_with("lease", CheckerLifetime::Temporary));
        let checker = pool.get_checker(&ctx, None);
        let released = Arc::new(AtomicBool::new(false));
        let notify = Arc::clone(&released);
        let region = tsrs_core::arena::current_region().unwrap();
        assert_eq!(region.allocated_bytes(), 0);
        region.on_free(Box::new(move || notify.store(true, Ordering::SeqCst)));
        drop(region);
        drop(checker);
        pool.discard();
        drop(pool);
        drop(program);
        session.close();
        drop(session);
        assert!(!released.load(Ordering::SeqCst));
        drop(ctx);
        assert!(released.load(Ordering::SeqCst));
    });
}

#[test]
fn interrupted_check_does_not_keep_its_request_lease_alive() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(db, CheckerPoolOptions::default());
        let program = program_of(db, &session);
        let pool = new_test_checker_pool(&program, CheckerPoolOptions::default());
        let weak_pool = Arc::downgrade(&pool);
        let ctx = with_checker_data_lease(&ctx_with("unwind", CheckerLifetime::Temporary));
        let file = tsrs_parser::parse_source_file(
            db,
            tsrs_ast::SourceFileParseOptions {
                file_name: "/src/empty.d.ts".to_string(),
                path: Path::from("/src/empty.d.ts"),
                ..Default::default()
            },
            "",
            tsrs_core::ScriptKind::TS,
        );
        assert!(file.is_declaration_file());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut checker = pool.get_checker(&ctx, None);
            // Force an unwind after the checker has retained its request context.
            let _ = checker.check_source_file_piece(&ctx, file, 0..1);
        }));
        assert!(result.is_err());
        assert_eq!(pool.region_counts(), (1, 1, 0));
        drop(pool);
        assert!(weak_pool.upgrade().is_some());
        drop(ctx);
        assert!(weak_pool.upgrade().is_none());
        session.close();
    });
}

#[test]
fn query_records_belong_to_the_slot_and_survive_reacquisition() {
    tsrs_compiler::with_session(|db| {
        let (session, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(30) },
        );
        let program = program_of(db, &session);
        let file = program.get_source_file("/src/index.ts").unwrap();
        let ctx = ctx_with("query", CheckerLifetime::Temporary);
        let before = db.checker.local_records().used_bytes();
        let id = program.with_type_checker(&ctx, Some(file), |checker| {
            assert!(checker.db.local_records().used_bytes() > 0);
            checker.owner_id()
        });
        assert_eq!(pool.checker_id(1), Some(id));
        assert_eq!(pool.query_sem_used(), 0);
        assert_eq!(pool.region_counts(), (0, 0, 0));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            program.with_type_checker(&ctx, Some(file), |_| panic!("end query"));
        }));
        assert!(result.is_err());
        assert_eq!(pool.query_sem_used(), 0);
        pool.with_checker(&ctx, Some(file), |checker| {
            assert_eq!(checker.owner_id(), id);
            cancel_checker(checker, file);
        });
        assert_eq!(pool.checker_id(1), None);
        assert_eq!(pool.region_counts(), (0, 0, 0));
        let next = pool.with_checker(&ctx, Some(file), |checker| checker.owner_id());
        assert_ne!(next, id);
        assert_eq!(db.checker.local_records().used_bytes(), before);

        // Direct clients may keep a type. They need the program's storage.
        let handle = pool.get_checker(&ctx, Some(file));
        let retained = handle.owner_id();
        assert_ne!(retained, next);
        assert!(std::ptr::eq(handle.db, &raw const db.checker));
        drop(handle);
        assert_eq!(program.with_type_checker(&ctx, Some(file), |c| c.owner_id()), retained);
        session.close();
    });
}

#[test]
fn diagnostics_outlive_canceled_checker_records() {
    tsrs_compiler::with_session(|db| {
        let (session, pool) = setup_checker_pool_session(db, CheckerPoolOptions::default());
        let program = program_of(db, &session);
        let file = program.get_source_file("/src/index.ts").unwrap();
        let ctx = ctx_with("diagnostics", CheckerLifetime::Diagnostics);
        let before = db.checker.local_records().used_bytes();
        program.get_semantic_diagnostics(&ctx, Some(file));
        let id = pool.checker_id(0).unwrap();
        let globals = pool.get_global_diagnostics();
        program.with_type_checker(&ctx, Some(file), |checker| {
            assert_eq!(checker.owner_id(), id);
            cancel_checker(checker, file);
        });
        assert_eq!(pool.checker_id(0), None);
        assert_eq!(pool.region_counts(), (0, 0, 0));
        assert_eq!(pool.get_global_diagnostics(), globals);
        assert!(globals.iter().any(|d| d.code() != 0));
        assert_eq!(db.checker.local_records().used_bytes(), before);
        session.close();
    });
}

fn cancel_checker<'db>(
    c: &mut tsrs_checker::Checker<'db, '_>,
    source_file: tsrs_core::P<'db, tsrs_ast::SourceFile<'db>>,
) {
    let (canceled_ctx, cancel) = Context::background().with_cancel();
    cancel.call();
    c.get_diagnostics_exported(&canceled_ctx, source_file);
    assert!(c.was_canceled());
}

// A checker can release its tables immediately. The program owns its returned
// types, and the request retains the region for client allocations.
#[test]
fn checker_pool_disposed_checker_freed_after_last_lease() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let source_file = program.get_source_file("/src/index.ts").expect("source file");
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(30) },
        );

        // Request A holds the query checker and releases it, keeping its results.
        let ctx_a = with_checker_data_lease(&ctx_with("lease-a", CheckerLifetime::Temporary));
        let host = program.checker_host();
        let owners = Arc::strong_count(&host);
        let literal = pool.get_checker(&ctx_a, None).get_string_literal_type_exported("leased");
        assert!(Arc::strong_count(&host) > owners);
        // Request B gets the same checker, is canceled, and the release disposes the checker.
        let ctx_b = with_checker_data_lease(&ctx_with("lease-b", CheckerLifetime::Temporary));
        let mut c = pool.get_checker(&ctx_b, None);
        cancel_checker(&mut c, source_file);
        drop(c);
        assert!(!pool.test_state(|st| st.checkers[1]), "canceled checker should be disposed");
        assert_eq!(Arc::strong_count(&host), owners, "leases must release checker tables");
        assert_eq!(pool.region_counts(), (1, 1, 0), "client region kept for both requests");
        drop(ctx_b);
        assert_eq!(pool.region_counts(), (1, 1, 0), "request A can still use the checker's data");
        drop(ctx_a);
        assert_eq!(pool.region_counts(), (0, 0, 0), "client region freed after its last request");
        assert!(matches!(
            literal.as_literal_type().value(),
            Some(tsrs_checker::LiteralValue::String("leased"))
        ));

        // Idle disposal of a checker no request holds frees it right away.
        let idle_pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: Duration::from_millis(100) },
        );
        let ctx = with_checker_data_lease(&ctx_with("lease-idle", CheckerLifetime::Temporary));
        drop(idle_pool.get_checker(&ctx, None));
        drop(ctx);
        std::thread::sleep(Duration::from_millis(500));
        assert!(!idle_pool.test_state(|st| st.checkers[1]), "idle checker should be disposed");
        assert_eq!(idle_pool.region_counts(), (0, 0, 0), "idle-disposed checker freed");
    });
}

// Direct clients can keep region data until the pool drops. The checker
// itself can be reclaimed as soon as it leaves the slot.
#[test]
fn checker_pool_disposed_checker_parked_when_data_escaped() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let source_file = program.get_source_file("/src/index.ts").expect("source file");
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 4, idle_timeout: secs(30) },
        );

        // Held without a lease (a caller outside a request): pinned.
        let host = program.checker_host();
        let owners = Arc::strong_count(&host);
        let mut c = pool.get_checker(&ctx_with("no-lease", CheckerLifetime::Temporary), None);
        let freed = Arc::new(AtomicBool::new(false));
        let on_free = Arc::clone(&freed);
        tsrs_core::arena::current_region()
            .expect("checker region active")
            .on_free(Box::new(move || on_free.store(true, Ordering::Relaxed)));
        cancel_checker(&mut c, source_file);
        drop(c);
        assert_eq!(pool.region_counts(), (1, 0, 1), "region held without a lease is parked");
        assert_eq!(Arc::strong_count(&host), owners, "pinned region kept the checker");

        // Something stored data of the checker's region in a longer-lived structure.
        let ctx = with_checker_data_lease(&ctx_with("escaped", CheckerLifetime::Temporary));
        let mut c = pool.get_checker(&ctx, None);
        {
            let region = tsrs_core::arena::current_region().unwrap();
            tsrs_core::arena::note_escape(region.allocator().alloc(1u64).addr());
        }
        cancel_checker(&mut c, source_file);
        drop(c);
        drop(ctx);
        assert_eq!(pool.region_counts(), (2, 0, 2), "region whose data escaped is parked");
        assert_eq!(Arc::strong_count(&host), owners, "escaped region kept the checker");

        // The pool accumulates the diagnostics checker's global diagnostics (`noLib`: missing global types).
        let ctx = with_checker_data_lease(&ctx_with("globals", CheckerLifetime::Diagnostics));
        drop(pool.get_checker(&ctx, None));
        assert_ne!(pool.get_global_diagnostics(), [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]);
        let mut c = pool.get_checker(&ctx, None);
        cancel_checker(&mut c, source_file);
        drop(c);
        drop(ctx);
        assert_eq!(
            pool.region_counts(),
            (2, 0, 2),
            "graph-owned diagnostics do not pin the checker region"
        );

        assert!(pool.get_global_diagnostics().iter().any(|d| d.code() != 0));
        assert!(!freed.load(Ordering::Relaxed));
        pool.discard();
        drop(pool);
        assert!(freed.load(Ordering::Relaxed));
    });
}

// tsrs-only (memory regions): a checker taken with `context.Background()` inside a request handler (call hierarchy,
// as in Go) gets the request's lease from the thread instead of being pinned.
#[test]
fn checker_pool_thread_lease_for_background_context() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(10) },
        );
        let program = program_of(db, &session);
        let source_file = program.get_source_file("/src/index.ts").expect("source file");
        let pool = new_test_checker_pool(
            &program,
            CheckerPoolOptions { max_checkers: 2, idle_timeout: secs(30) },
        );

        let ctx = with_checker_data_lease(&ctx_with("request", CheckerLifetime::Temporary));
        let scope = enter_checker_data_lease(&ctx);
        let mut c = pool.get_checker(&Context::background(), None);
        cancel_checker(&mut c, source_file);
        drop(c);
        assert_eq!(pool.region_counts(), (1, 1, 0), "kept for the request, not pinned");
        drop(scope);
        drop(ctx);
        assert_eq!(pool.region_counts(), (0, 0, 0), "freed once the request is done");
    });
}

// The pool merges global diagnostics after the checker leaves its region.
// Both sets of related messages must remain readable through the file graph.
#[test]
fn merged_global_diagnostic_outlives_the_checker_region() {
    tsrs_compiler::with_session(|db| {
        use tsrs_ast::{DiagnosticExt, new_compiler_diagnostic};
        use tsrs_diagnostics as diagnostics;
        let region = Region::new(1 << 16);
        let (first, second) = {
            let _scope = region.enter();
            let related = |name: &str| {
                new_compiler_diagnostic(db, &diagnostics::X_0_IS_DECLARED_HERE, &[&name])
            };
            (
                new_compiler_diagnostic(db, &diagnostics::CANNOT_FIND_GLOBAL_TYPE_0, &[&"Array"])
                    .add_related_info(Some(related("a"))),
                new_compiler_diagnostic(db, &diagnostics::CANNOT_FIND_GLOBAL_TYPE_0, &[&"Array"])
                    .add_related_info(Some(related("b"))),
            )
        };
        let merged = accumulate_global_diagnostics(&<[_; 2]>::from((first, second)));
        assert_eq!(merged.len(), 1);
        let owner = region.weak();
        drop(region);
        assert!(owner.upgrade().is_none());
        assert!(db.local().contains(merged[0].addr()));
        let information = merged[0].related_information();
        assert_eq!(information.len(), 2);
        assert!(information.iter().all(|item| db.local().contains(item.addr())));
        let mut messages = information.iter().map(|item| item.localize()).collect::<Vec<_>>();
        messages.sort_unstable();
        assert_eq!(messages, ["'a' is declared here.", "'b' is declared here."]);
    });
}

// Not a Go test. Requests waiting for a busy checker give back their run slot (`tsrs_core::runslots`), so as many of
// them as there are slots do not keep a request that needs no checker from running.
#[test]
fn waiting_for_a_checker_gives_back_the_run_slot() {
    tsrs_compiler::with_session(|db| {
        let (_, pool) = setup_checker_pool_session(
            db,
            CheckerPoolOptions { max_checkers: 2, ..Default::default() },
        );
        let (ctx, cancel) = Context::background().with_cancel();
        let held = pool.get_checker(&with_request_id(&ctx, "holder"), None);
        let slots = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        std::thread::scope(|s| {
            for i in 0..slots {
                let (pool, ctx) = (&pool, with_request_id(&ctx, &format!("waiter-{i}")));
                s.spawn(move || tsrs_core::runslots::run(|| drop(pool.get_checker(&ctx, None))));
            }
            std::thread::sleep(Duration::from_millis(100));
            let (tx, rx) = std::sync::mpsc::channel();
            s.spawn(move || tsrs_core::runslots::run(|| tx.send(()).unwrap()));
            let ran = rx.recv_timeout(Duration::from_secs(10));
            drop(held);
            ran.expect("a job without a checker waited behind jobs waiting for one");
        });
        cancel.call();
    });
}
