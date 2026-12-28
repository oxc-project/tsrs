// Port of tsc/internal/project/bulkcache_test.go (TestBulkCacheInvalidation). Only the subtest that checks
// that Created events reload cached files is ported so far.

use tsrs_core::context::Context;
use tsrs_lsproto as lsproto;

use crate::projecttestutil::setup;

// bulkcache_test.go:24
const BASE_FILES: &[(&str, &str)] = &[
    (
        "/project/tsconfig.json",
        r#"{
			"compilerOptions": {
				"strict": true,
				"target": "es2015",
				"types": ["node"]
			},
			"include": ["src/**/*"]
		}"#,
    ),
    ("/project/src/index.ts", r#"import { helper } from "./helper"; console.log(helper);"#),
    ("/project/src/helper.ts", r#"export const helper = "test";"#),
    ("/project/src/utils/lib.ts", r#"export function util() { return "util"; }"#),
    ("/project/node_modules/@types/node/index.d.ts", r#"import "./fs"; import "./console";"#),
    ("/project/node_modules/@types/node/fs.d.ts", ""),
    ("/project/node_modules/@types/node/console.d.ts", ""),
];

// bulkcache_test.go:419
fn generate_file_events(
    count: usize,
    path_prefix: &str,
    path_suffix: &str,
    change_type: lsproto::FileChangeType,
) -> Vec<lsproto::FileEvent> {
    (0..count)
        .map(|i| lsproto::FileEvent {
            uri: lsproto::DocumentUri(format!("{path_prefix}{i}{path_suffix}")),
            type_: change_type,
        })
        .collect()
}

fn large_all_created_batch_reloads_cached_file(event_count: usize, event_uri: &str) {
    tsrs_compiler::with_session(|db| {
        let ctx = Context::background();
        let (session, utils) = setup(db, BASE_FILES);
        let index_uri = lsproto::DocumentUri("file:///project/src/index.ts".to_string());

        session.did_open_file(
            db,
            &ctx,
            index_uri.clone(),
            1,
            BASE_FILES
                .iter()
                .find(|(name, _)| *name == "/project/src/index.ts")
                .unwrap()
                .1
                .to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let ls = session.get_language_service(db, &ctx, &index_uri).unwrap();
        assert_eq!(
            ls.get_program().get_source_file("/project/src/helper.ts").unwrap().text(),
            r#"export const helper = "test";"#
        );

        utils
            .fs()
            .write_file("/project/src/helper.ts", r#"export const helper = "updated";"#)
            .unwrap();

        let mut file_events = generate_file_events(
            event_count,
            "file:///project/generated/file",
            ".ts",
            lsproto::FileChangeType::CREATED,
        );
        file_events.push(lsproto::FileEvent {
            uri: lsproto::DocumentUri(event_uri.to_string()),
            type_: lsproto::FileChangeType::CREATED,
        });
        session.did_change_watched_files(db, &ctx, &file_events);

        let ls = session.get_language_service(db, &ctx, &index_uri).unwrap();
        assert_eq!(
            ls.get_program().get_source_file("/project/src/helper.ts").unwrap().text(),
            r#"export const helper = "updated";"#
        );
    });
}

// bulkcache_test.go:119 TestBulkCacheInvalidation/large all-created batch reloads cached file/single parent directory
#[test]
fn large_all_created_batch_reloads_cached_file_single_parent_directory() {
    large_all_created_batch_reloads_cached_file(0, "file:///project/src");
}

// bulkcache_test.go:119 TestBulkCacheInvalidation/large all-created batch reloads cached file/excessive exact file
#[test]
fn large_all_created_batch_reloads_cached_file_excessive_exact_file() {
    large_all_created_batch_reloads_cached_file(1001, "file:///project/src/helper.ts");
}

// bulkcache_test.go:119 TestBulkCacheInvalidation/large all-created batch reloads cached file/excessive parent directory
#[test]
fn large_all_created_batch_reloads_cached_file_excessive_parent_directory() {
    large_all_created_batch_reloads_cached_file(1001, "file:///project/src");
}
