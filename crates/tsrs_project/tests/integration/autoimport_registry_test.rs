// Port of tsc/internal/ls/autoimport/registry_test.go. Its tests drive a project `Session`, which `tsrs_ls` cannot
// depend on, so they live with the session tests. Only TestUnsavedExportAfterAutoImportsComputed is ported so far.

use tsrs_core::context::Context;
use tsrs_ls::autoimport::{BucketStats, CacheStats};
use tsrs_lsproto as lsproto;
use tsrs_project::Session;

use crate::projecttestutil::setup;

// registry_test.go:1262
fn auto_import_stats(session: &Session) -> CacheStats {
    let snapshot = session.snapshot();
    let registry = snapshot.auto_import_registry().expect("auto import registry not initialized");
    registry.get_cache_stats()
}

// registry_test.go:1272
fn single_bucket(buckets: Vec<BucketStats>) -> BucketStats {
    assert_eq!(buckets.len(), 1, "expected 1 bucket, got {}", buckets.len());
    buckets.into_iter().next().unwrap()
}

// registry_test.go:1280 TestUnsavedExportAfterAutoImportsComputed
#[test]
fn unsaved_export_after_auto_imports_computed() {
    tsrs_compiler::with_session(|db| {
        let root = "/home/src/proj";
        let exporter_path = format!("{root}/exporter.ts");
        let tsconfig_path = format!("{root}/tsconfig.json");
        let files = [
            (exporter_path.as_str(), ""),
            (
                tsconfig_path.as_str(),
                r#"{"compilerOptions":{"module":"esnext","moduleResolution":"bundler","strict":true,"noEmit":true},"include":["*.ts"]}"#,
            ),
        ];
        let (session, _) = setup(db, &files);
        let ctx = Context::background();
        let importer = lsproto::DocumentUri(format!("file://{root}/importer.ts"));
        let exporter = lsproto::DocumentUri(format!("file://{root}/exporter.ts"));

        session.did_open_file(
            db,
            &ctx,
            importer.clone(),
            1,
            "export {};".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_current_language_service_with_auto_imports(db, &ctx, &importer).unwrap();
        session.did_close_file(db, &ctx, importer.clone());

        session.did_open_file(
            db,
            &ctx,
            exporter.clone(),
            1,
            "export function unsavedFn() {}".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx, &exporter).unwrap();
        session.did_open_file(
            db,
            &ctx,
            importer.clone(),
            1,
            "unsavedFn;".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        // Rebuilding the index should retain the exported names without
        // keeping the extraction checker's types in the session graph.
        let before = db.checker.local_records().used_bytes();
        session.get_current_language_service_with_auto_imports(db, &ctx, &importer).unwrap();
        let stats = auto_import_stats(&session);
        let bucket = single_bucket(stats.project_buckets);
        assert_eq!(db.checker.local_records().used_bytes(), before);
        assert!(
            bucket.export_count > 0,
            "exporter.ts exports should be indexed: {} ({} exports, {} files)",
            bucket.name,
            bucket.export_count,
            bucket.file_count
        );
        session.close();
    });
}
