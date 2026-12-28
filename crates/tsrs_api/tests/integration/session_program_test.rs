// Port of tsc/internal/api/session_program_test.go: Program requests through an API session attached to a language
// server's project session (`Session::new_lsp_session`). Requests go through `handle_request`, so the params are
// decoded as on the wire.

use std::sync::Arc;

use tsrs_contentmappertest as contentmappertest;
use tsrs_core::context::{CheckerLifetime, Context, with_checker_lifetime};
use tsrs_core::json::{self, Value};
use tsrs_lsproto as lsproto;
use tsrs_project::{SessionInit, SessionOptions};
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_api::handler::{ApiResult, Handler, Response};
use tsrs_api::session::Session;

// projecttestutil.go GetSessionInitOptions + project.NewSession.
fn new_project_session<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
    options: SessionOptions,
    spawner: Option<Arc<dyn tsrs_contentmapper::Spawner>>,
) -> Arc<tsrs_project::Session<'db>> {
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(
        files.iter().map(|(k, v)| (k.to_string(), vfstest::MapFile::from(v.to_string()))),
        false, /*useCaseSensitiveFileNames*/
    ))));
    tsrs_project::new_session(
        db,
        &SessionInit {
            background_ctx: Context::background(),
            options: Arc::new(options),
            fs,
            client: None,
            logger: None,
            npm_executor: None,
            spawner,
            content_mapper_logger: None,
            parse_cache: None,
            content_mapped_parse_cache: None,
        },
    )
}

fn session_options(current_directory: &str, run_external_code: bool) -> SessionOptions {
    SessionOptions {
        current_directory: current_directory.to_string(),
        default_library_path: bundled::lib_path(),
        typings_location: "/home/src/Library/Caches/typescript".to_string(),
        position_encoding: lsproto::PositionEncodingKind::UTF8,
        run_external_code,
        ..Default::default()
    }
}

fn request(session: &Session<'_>, method: &str, params: &str) -> ApiResult<String> {
    match session.handle_request(method, params.as_bytes())? {
        Response::Json(text) => Ok(text),
        Response::Binary(_) => panic!("unexpected binary response"),
    }
}

fn get<'a>(v: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(v, |cur, key| match cur {
        Value::Object(o) => o.get(key).unwrap_or_else(|| panic!("missing {key} in {cur:?}")),
        Value::Array(a) => &a[key.parse::<usize>().unwrap()],
        _ => panic!("cannot index {key} in {cur:?}"),
    })
}

fn number(v: &Value) -> u64 {
    match v {
        Value::Number(n) => *n as u64,
        other => panic!("not a number: {other:?}"),
    }
}

// session_program_test.go:15
#[test]
fn program_source_file_includes_supplemental_file() {
    tsrs_compiler::with_session(|db| {
        const SUPPLEMENTAL_FILE_NAME: &str = "/home/project/app.box.0.ts";
        const MAIN: &str = "const value: number = supplementalValue;";
        let package_json = contentmappertest::package_json(contentmappertest::SUPPLEMENTAL_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{"compilerOptions":{"noLib":true},"files":["app.box","main.ts","missing.ts"],"contentMappers":[{"package":"mapper","extensions":[".box"]}]}"#,
            ),
            ("/home/project/node_modules/mapper/package.json", package_json.as_str()),
            ("/home/project/app.box", "declare const supplementalValue: number;"),
            ("/home/project/main.ts", MAIN),
        ];
        let project_session = new_project_session(
            db,
            &files,
            session_options("/home/project", true),
            Some(contentmappertest::new_spawner()),
        );
        project_session.did_open_file(
            db,
            &Context::background(),
            lsproto::DocumentUri("file:///home/project/main.ts".to_string()),
            1,
            MAIN.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let response: Value =
            json::unmarshal(&request(&session, "getCurrentLanguageServerSnapshot", "{}").unwrap())
                .unwrap();
        let snapshot = number(get(&response, "snapshot"));
        let project = number(get(&response, "projects.0.handle"));

        let sd = session.snapshot_data(snapshot).unwrap();
        assert!(sd.snapshot.get_file(SUPPLEMENTAL_FILE_NAME).is_none());
        drop(sd);
        let source_file = request(
            &session,
            "getSourceFile",
            &format!(
                r#"{{"snapshot":{snapshot},"project":{project},"file":"{SUPPLEMENTAL_FILE_NAME}"}}"#
            ),
        )
        .unwrap();
        assert_ne!(source_file, "null");

        session.close();
        project_session.close();
    });
}

// session_program_test.go:52
#[test]
fn program_statistics_use_api_checker() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let project_session = new_project_session(
            db,
            &[(FILE_NAME, "export const value = 1;")],
            session_options("/", false),
            None,
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let response: Value = json::unmarshal(
        &request(
            &session,
            "createSnapshot",
            &format!(
                r#"{{"createPrograms":[{{"rootFiles":["{FILE_NAME}"],"compilerOptions":{{"noLib":true}}}}]}}"#
            ),
        )
        .unwrap(),
    )
    .unwrap();
        let snapshot = number(get(&response, "snapshot"));
        let project = number(get(&response, "projects.0.handle"));

        // Go `setupChecker`: the program's persistent API checker, released (`setup.done()`) before the request.
        let expected = {
            let sd = session.snapshot_data(snapshot).unwrap();
            let program = sd.get_program(tsrs_project::Handle(project)).unwrap();
            let file = program.get_source_file(FILE_NAME).unwrap();
            let mut checker = program.get_type_checker(&with_checker_lifetime(
                &Context::background(),
                CheckerLifetime::API,
            ));
            checker.get_type_at_location(file.statements().nodes()[0]);
            let sizes = checker.get_relation_cache_sizes();
            format!(
                r#"{{"nodeCount":{},"identifierCount":{},"symbolCount":{},"typeCount":{},"instantiationCount":{},"relationCacheSizes":{{"assignable":{},"identity":{},"subtype":{},"strictSubtype":{}}}}}"#,
                file.node_count.get(),
                file.identifier_count.get(),
                file.symbol_count.get() + checker.symbol_count as usize,
                checker.type_count,
                checker.total_instantiation_count,
                sizes.assignable,
                sizes.identity,
                sizes.subtype,
                sizes.strict_subtype,
            )
        };

        let params = format!(r#"{{"snapshot":{snapshot},"project":{project}}}"#);
        let actual = request(&session, "getProgramStatistics", &params).unwrap();
        assert_eq!(actual, json::marshal(&json::unmarshal(&expected).unwrap()).unwrap());
        let Err(err) = request(
            &session,
            "getProgramStatistics",
            &format!(r#"{{"snapshot":{snapshot},"project":999999}}"#),
        ) else {
            panic!("statistics for an unknown project")
        };
        assert!(err.to_string().contains("not found"), "{err}");

        session.close();
        project_session.close();
    });
}
