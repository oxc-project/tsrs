use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::*;
use tsrs_api::{Session, SessionOptions};
use tsrs_core::json::{self, Value};
use tsrs_vfs::{bundled, osvfs, wrapvfs};

#[test]
fn build_response_keeps_source_excerpts_and_related_positions() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("build-diagnostic");
        let cfg = dir.write("tsconfig.json", r#"{"files":["a.ts"]}"#);
        let declaration = "interface A { x: number }\n";
        let assignment = "/* 😀 */ export const a: A = { x: 'bad' };\n";
        let file = dir.write("a.ts", &format!("{declaration}{assignment}"));
        let session = session(db, &dir.dir(), false);
        let created = call(
            &session,
            "createBuildOrchestrator",
            &format!(r#"{{"rootNames":[{}]}}"#, quote(&cfg)),
        );
        let params = format!(
            r#"{{"buildOrchestratorID":{}}}"#,
            num_of(get(&created, "buildOrchestratorID"))
        );
        let result = call(&session, "build", &params);
        call(&session, "disposeBuildOrchestrator", &params);
        let diagnostic = get(&result, "diagnostics.0");
        assert_eq!(str_of(get(diagnostic, "fileName")), file);
        assert_eq!(str_of(get(diagnostic, "sourceLines.0.text")), assignment);
        let prefix = assignment.split_once("x:").unwrap().0;
        assert_eq!(
            num_of(get(diagnostic, "startPosition.character")),
            prefix.encode_utf16().count() as u64
        );
        let related = get(diagnostic, "relatedInformation.0");
        assert_eq!(str_of(get(related, "sourceLines.0.text")), declaration);
        assert_eq!(num_of(get(related, "startPosition.line")), 0);
    });
}

#[test]
fn failed_replacement_build_preserves_the_last_successful_build_for_cleaning() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("build-unwind");
        let config = |output: &str| {
            format!(r#"{{"compilerOptions":{{"outDir":"{output}"}},"files":["a.ts"]}}"#)
        };
        let cfg = dir.write("tsconfig.json", &config("out"));
        dir.write("a.ts", "export const value = 1;\n");

        let fail_read = Arc::new(AtomicBool::new(false));
        let fs_fail_read = Arc::clone(&fail_read);
        let fs = wrapvfs::wrap(
            osvfs::fs(),
            wrapvfs::Replacements {
                read_file: Some(Box::new(move |path| {
                    if path.ends_with("/a.ts") {
                        assert!(
                            !fs_fail_read.swap(false, Ordering::SeqCst),
                            "injected build read failure"
                        );
                    }
                    osvfs::fs().read_file(path)
                })),
                ..Default::default()
            },
        );
        let session = Session::new(
            db,
            SessionOptions {
                cwd: dir.dir(),
                default_library_path: bundled::lib_path(),
                fs: Arc::new(bundled::wrap_fs(fs)),
                binary_responses: false,
                run_external_code: false,
                content_mapper_spawner: None,
            },
        );
        let created = call(
            &session,
            "createBuildOrchestrator",
            &format!(r#"{{"rootNames":[{}]}}"#, quote(&cfg)),
        );
        let params = format!(
            r#"{{"buildOrchestratorID":{}}}"#,
            json::marshal(get(&created, "buildOrchestratorID")).unwrap()
        );
        let first = call(&session, "build", &params);
        assert_eq!(get(&first, "status"), &Value::Number(0.0));
        assert!(dir.0.join("out/a.js").is_file());

        dir.write("tsconfig.json", &config("next-out"));
        fail_read.store(true, Ordering::SeqCst);
        let error = call_err(&session, "build", &params);
        assert!(error.contains("injected build read failure"), "{error}");
        assert!(
            !fail_read.load(Ordering::SeqCst),
            "the replacement build must reach the failing read"
        );

        let cleaned = call(&session, "cleanBuild", &params);
        assert_eq!(get(&cleaned, "status"), &Value::Number(0.0));
        assert!(!dir.0.join("out/a.js").exists());
        let rebuilt = call(&session, "build", &params);
        assert_eq!(get(&rebuilt, "status"), &Value::Number(0.0));
        assert!(dir.0.join("next-out/a.js").is_file());
        call(&session, "disposeBuildOrchestrator", &params);
    });
}

/// session.go `handleBuild` and `handleCleanBuild` pass the request's context to the orchestrator: a cancelled request
/// builds and deletes nothing and reports `ExitStatusCancelled`.
#[test]
fn cancelled_request_builds_and_cleans_nothing() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("build-cancelled");
        let cfg =
            dir.write("tsconfig.json", r#"{"compilerOptions":{"outDir":"out"},"files":["a.ts"]}"#);
        dir.write("a.ts", "export const value = 1;\n");
        let session = Session::new(
            db,
            SessionOptions {
                cwd: dir.dir(),
                default_library_path: bundled::lib_path(),
                fs: Arc::new(bundled::wrap_fs(osvfs::fs())),
                binary_responses: false,
                run_external_code: false,
                content_mapper_spawner: None,
            },
        );
        let created = call(
            &session,
            "createBuildOrchestrator",
            &format!(r#"{{"rootNames":[{}]}}"#, quote(&cfg)),
        );
        let params = format!(
            r#"{{"buildOrchestratorID":{}}}"#,
            json::marshal(get(&created, "buildOrchestratorID")).unwrap()
        );
        let (ctx, cancel) = tsrs_core::context::Context::background().with_cancel();
        cancel.call();
        // ExitStatusCancelled.
        let cancelled_status = Value::Number(6.0);

        let built =
            tsrs_api::session::with_request_context(&ctx, || call(&session, "build", &params));
        assert_eq!(get(&built, "status"), &cancelled_status);
        assert!(!dir.0.join("out/a.js").exists());

        let built = call(&session, "build", &params);
        assert_eq!(get(&built, "status"), &Value::Number(0.0));
        assert!(dir.0.join("out/a.js").is_file());
        let cleaned =
            tsrs_api::session::with_request_context(&ctx, || call(&session, "cleanBuild", &params));
        assert_eq!(get(&cleaned, "status"), &cancelled_status);
        assert!(dir.0.join("out/a.js").is_file(), "a cancelled clean deleted outputs");
        call(&session, "disposeBuildOrchestrator", &params);
    });
}

#[test]
fn replacement_builds_keep_their_records_out_of_the_session_graph() {
    if !crate::isolated::in_child(
        "build_test::replacement_builds_keep_their_records_out_of_the_session_graph",
    ) {
        return;
    }
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("build-graph");
        let cfg =
            dir.write("tsconfig.json", r#"{"compilerOptions":{"outDir":"out"},"files":["a.ts"]}"#);
        let session = session(db, &dir.dir(), false);
        let session_bytes =
            || (db.config.files.local().used_bytes(), db.checker.local_records().used_bytes());
        let before = session_bytes();
        // The API parses response files once. Invalid options produce temporary
        // command diagnostics that are excluded from the build result.
        let args = dir.write("args.txt", &format!("--unknownBuildOption \"{cfg}\""));
        let created = call(
            &session,
            "createBuildOrchestrator",
            &format!(r#"{{"rootNames":[{}]}}"#, quote(&format!("@{args}"))),
        );
        dir.write("args.txt", "missing/tsconfig.json");
        let params = format!(
            r#"{{"buildOrchestratorID":{}}}"#,
            num_of(get(&created, "buildOrchestratorID"))
        );

        for n in 0..4 {
            dir.write("a.ts", &format!("export const a = {n};\n"));
            let built = call(&session, "build", &params);
            assert_eq!(get(&built, "status"), &Value::Number(0.0));
            assert!(dir.0.join("out/a.js").is_file());
            let cleaned = call(&session, "cleanBuild", &params);
            assert_eq!(get(&cleaned, "status"), &Value::Number(0.0));
            assert!(!dir.0.join("out/a.js").exists());
        }
        call(&session, "disposeBuildOrchestrator", &params);
        assert_eq!(session_bytes(), before);
    });
}
