use crate::common::*;
use std::sync::{Arc, Mutex};
use tsrs_api::{ApiResult, ClientConn};
use tsrs_core::json::{self, Value};

#[test]
fn resolve_module_name_standalone_and_static() {
    let dir = TempDir::new("mr");
    dir.write(
        "node_modules/pkg/package.json",
        r#"{"name":"pkg","version":"1.2.3","types":"index.d.ts"}"#,
    );
    let idx = dir.write("node_modules/pkg/index.d.ts", "export declare const v: number;");
    let alias = dir.write("src/real.ts", "export const real = 1;");
    let s = session(&dir.dir(), false);
    let id = call(
        &s,
        "createModuleResolver",
        r#"{"compilerOptions":{"moduleResolution":100,"module":99}}"#,
    );
    let r = call(
        &s,
        "resolveModuleName",
        &format!(
            "{{\"resolver\":{},\"moduleName\":\"pkg\",\"containingDirectory\":{}}}",
            json::marshal(&id).unwrap(),
            quote(&dir.path("src"))
        ),
    );
    assert_eq!(str_of(get(&r, "resolvedModule.resolvedFileName")), idx);
    assert_eq!(str_of(get(&r, "resolvedModule.extension")), ".d.ts");
    assert_eq!(get(&r, "resolvedModule.isExternalLibraryImport"), &Value::Bool(true));
    assert_eq!(str_of(get(&r, "resolvedModule.packageId.version")), "1.2.3");
    let r = call(
        &s,
        "resolveModuleName",
        &format!(
            "{{\"resolver\":{},\"moduleName\":\"missing\",\"containingDirectory\":{}}}",
            json::marshal(&id).unwrap(),
            quote(&dir.dir())
        ),
    );
    assert_eq!(get(&r, "resolvedModule"), &Value::Null);

    // Static entries feed createProgram: "virtual" resolves to src/real.ts without any file named virtual.
    let main = dir
        .write("src/main.ts", "import { real } from 'virtual';\nexport const x: string = real;\n");
    let sid = call(
        &s,
        "createModuleResolver",
        &format!(
            "{{\"compilerOptions\":{{\"moduleResolution\":100,\"module\":99}},\"moduleResolutions\":{{\"fallback\":\"resolve\",\"entries\":[{{\"moduleName\":\"virtual\",\"result\":{{\"resolvedFileName\":{}}}}}]}}}}",
            quote(&alias)
        ),
    );
    let r = call(
        &s,
        "createSnapshot",
        &format!(
            "{{\"createPrograms\":[{{\"rootFiles\":[{}],\"compilerOptions\":{{\"module\":99,\"moduleResolution\":100,\"strict\":true}},\"options\":{{\"moduleResolver\":{}}}}}]}}",
            quote(&main),
            json::marshal(&sid).unwrap()
        ),
    );
    let snap = json::marshal(get(&r, "snapshot")).unwrap();
    let project = project_handle(
        &s,
        num_of(get(&r, "snapshot")),
        str_of(get(&r, "operation.createdPrograms.0")),
    );
    let sp = format!("\"snapshot\":{snap},\"project\":{project}");
    let names = call(&s, "getSourceFileNames", &format!("{{{sp}}}"));
    assert!(json::marshal(&names).unwrap().contains(&alias));
    let d = call(&s, "getSemanticDiagnostics", &format!("{{{sp},\"files\":[{}]}}", quote(&main)));
    assert_eq!(get(&d, "0.code"), &Value::Number(2322.0), "{}", json::marshal(&d).unwrap());

    let e = call_err(
        &s,
        "createModuleResolver",
        r#"{"compilerOptions":{},"moduleResolutions":{"fallback":"maybe","entries":[]}}"#,
    );
    assert!(e.contains("invalid module resolution fallback"), "{e}");
    call(
        &s,
        "releaseModuleResolver",
        &format!("{{\"resolver\":{}}}", json::marshal(&sid).unwrap()),
    );
    let e = call_err(
        &s,
        "releaseModuleResolver",
        &format!("{{\"resolver\":{}}}", json::marshal(&sid).unwrap()),
    );
    assert!(e.contains("not found"), "{e}");
}

struct FakeConn {
    target: String,
    calls: Mutex<Vec<(String, String)>>,
}

impl ClientConn for FakeConn {
    fn call(&self, method: &str, params: &str) -> ApiResult<String> {
        self.calls.lock().unwrap().push((method.to_string(), params.to_string()));
        if params.contains("\"moduleName\":\"cb\"") || params.contains("\"moduleName\":\"./c.ts\"")
        {
            Ok(format!("{{\"resolvedFileName\":{}}}", quote(&self.target)))
        } else {
            Ok("null".to_string())
        }
    }
}

#[test]
fn custom_module_resolutions_skip_disk_layout_import_diagnostics() {
    let dir = TempDir::new("custom_module_resolution_rewrite");
    let root = dir.write(
        "src/a.ts",
        "import { b } from './b.ts'; import { c } from './c.ts'; export const a = b + c;",
    );
    let static_target = dir.write("src/b.ts", "export const b = 1;");
    let callback_target = dir.write("src/c.ts", "export const c = 2;");
    let s = session(&dir.dir(), false);
    let conn =
        Arc::new(FakeConn { target: callback_target.clone(), calls: Mutex::new(Vec::new()) });
    s.set_connection(Arc::<FakeConn>::clone(&conn));

    let compiler_options = format!(
        r#"{{"noLib":true,"module":199,"moduleResolution":99,"rewriteRelativeImportExtensions":true,"outDir":{}}}"#,
        quote(&dir.path("out"))
    );
    let resolver = call(
        &s,
        "createModuleResolver",
        &format!(
            r#"{{"compilerOptions":{compiler_options},"moduleResolutions":{{"fallback":"resolve","entries":[{{"moduleName":"./b.ts","result":{{"resolvedFileName":{}}}}}]}},"resolveModuleNameCallback":"resolveCb"}}"#,
            quote(&static_target)
        ),
    );
    let response = call(
        &s,
        "createSnapshot",
        &format!(
            r#"{{"createPrograms":[{{"rootFiles":[{},{},{}],"compilerOptions":{compiler_options},"options":{{"moduleResolver":{}}}}}]}}"#,
            quote(&root),
            quote(&static_target),
            quote(&callback_target),
            json::marshal(&resolver).unwrap()
        ),
    );
    let snapshot = json::marshal(get(&response, "snapshot")).unwrap();
    let project = project_handle(
        &s,
        num_of(get(&response, "snapshot")),
        str_of(get(&response, "operation.createdPrograms.0")),
    );
    let diagnostics = call(
        &s,
        "getSemanticDiagnostics",
        &format!(r#"{{"snapshot":{snapshot},"project":{},"files":[{}]}}"#, project, quote(&root)),
    );
    assert_eq!(diagnostics, Value::Array(vec![]), "{}", json::marshal(&diagnostics).unwrap());
    let calls = conn.calls.lock().unwrap();
    assert!(calls.iter().any(|(_, p)| p.contains("\"moduleName\":\"./c.ts\"")));
}

#[test]
fn callback_module_resolver_calls_client() {
    let dir = TempDir::new("mrcb");
    let target = dir.write("lib/target.ts", "export const t = 1;");
    let main = dir.write("main.ts", "import { t } from 'cb';\nexport const y = t;\n");
    let s = session(&dir.dir(), false);
    // Without a connection, callback resolvers cannot be used for programs.
    let id = call(
        &s,
        "createModuleResolver",
        r#"{"compilerOptions":{"moduleResolution":100,"module":99},"resolveModuleNameCallback":"resolveCb"}"#,
    );
    let req = format!(
        "{{\"createPrograms\":[{{\"rootFiles\":[{}],\"compilerOptions\":{{\"module\":99,\"moduleResolution\":100}},\"options\":{{\"moduleResolver\":{}}}}}]}}",
        quote(&main),
        json::marshal(&id).unwrap()
    );
    let e = call_err(&s, "createSnapshot", &req);
    assert!(e.contains("API connection is not initialized"), "{e}");

    let conn = Arc::new(FakeConn { target: target.clone(), calls: Mutex::new(Vec::new()) });
    s.set_connection(Arc::<FakeConn>::clone(&conn));
    let r = call(&s, "createSnapshot", &req);
    let snap = json::marshal(get(&r, "snapshot")).unwrap();
    let project = project_handle(
        &s,
        num_of(get(&r, "snapshot")),
        str_of(get(&r, "operation.createdPrograms.0")),
    );
    let names =
        call(&s, "getSourceFileNames", &format!("{{\"snapshot\":{snap},\"project\":{project}}}"));
    assert!(json::marshal(&names).unwrap().contains(&target));
    let calls = conn.calls.lock().unwrap().clone();
    let cb =
        calls.iter().find(|(_, p)| p.contains("\"moduleName\":\"cb\"")).expect("callback for cb");
    assert_eq!(cb.0, "resolveCb");
    assert!(cb.1.contains("\"inProgressSnapshot\":"), "{}", cb.1);

    let r = call(
        &s,
        "resolveModuleName",
        &format!(
            "{{\"resolver\":{},\"moduleName\":\"cb\",\"containingDirectory\":{},\"snapshot\":{snap}}}",
            json::marshal(&id).unwrap(),
            quote(&dir.dir())
        ),
    );
    assert_eq!(str_of(get(&r, "resolvedModule.resolvedFileName")), target);
    let last = conn.calls.lock().unwrap().last().unwrap().1.clone();
    assert!(last.contains(&format!("\"snapshot\":{snap}")), "{last}");
}

// session_module_resolution_test.go:69. A resolver created for a config resolves with that config's content mapper
// extensions; one without a config uses the union of the snapshot's.
#[test]
fn content_mapper_module_resolver_project_context() {
    let dir = TempDir::new("mr-cm");
    let a = dir.write(
        "a/tsconfig.json",
        r#"{
			"files": ["a.ts"], "compilerOptions": {"noLib": true},
			"contentMappers": [{"package": "mapper", "extensions": [".blob.toml"], "include": ["../b"]}]
		}"#,
    );
    let b = dir.write(
        "b/tsconfig.json",
        r#"{
			"files": ["b.ts"], "compilerOptions": {"noLib": true},
			"contentMappers": [{"package": "mapper", "extensions": [".toml"]}]
		}"#,
    );
    dir.write("a/a.ts", "export {};");
    dir.write("b/b.ts", "export {};");
    dir.write("b/x.blob.toml", "");
    dir.write("c/x.blob.toml", "");
    dir.write(
        "node_modules/mapper/package.json",
        r#"{
			"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"]}}
		}"#,
    );
    let fs: Arc<dyn tsrs_vfs::FS> = Arc::new(tsrs_vfs::bundled::wrap_fs(tsrs_vfs::osvfs::fs()));
    let s = tsrs_api::Session::new(tsrs_api::SessionOptions {
        cwd: dir.dir(),
        default_library_path: tsrs_vfs::bundled::lib_path(),
        fs,
        binary_responses: false,
        run_external_code: true,
        content_mapper_spawner: None,
    });
    let r =
        call(&s, "createSnapshot", &format!(r#"{{"openProjects":[{},{}]}}"#, quote(&a), quote(&b)));
    let snap = json::marshal(get(&r, "snapshot")).unwrap();
    for (config_path, directory, extension) in
        [(b, dir.path("b"), ".toml"), (String::new(), dir.path("c"), ".blob.toml")]
    {
        let resolver = call(
            &s,
            "createModuleResolver",
            &format!(
                r#"{{"compilerOptions":{{"configFilePath":{},"module":200,"moduleResolution":100}}}}"#,
                quote(&config_path)
            ),
        );
        let result = call(
            &s,
            "resolveModuleName",
            &format!(
                r#"{{"snapshot":{snap},"resolver":{},"moduleName":"./x.blob.toml","containingDirectory":{}}}"#,
                json::marshal(&resolver).unwrap(),
                quote(&directory)
            ),
        );
        assert_ne!(get(&result, "resolvedModule"), &Value::Null, "{directory}");
        assert_eq!(str_of(get(&result, "resolvedModule.extension")), extension, "{directory}");
    }
}
