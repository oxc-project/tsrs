use crate::common::*;
use std::sync::{Arc, Mutex};
use tsrs_api::{ApiResult, ClientConn, Handler, Response, Session};
use tsrs_core::json::{self, Value};

#[test]
fn resolve_module_name_standalone_and_static() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("mr");
        dir.write(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","version":"1.2.3","types":"index.d.ts"}"#,
        );
        let idx = dir.write("node_modules/pkg/index.d.ts", "export declare const v: number;");
        let alias = dir.write("src/real.ts", "export const real = 1;");
        let s = server(db, &dir.dir(), false);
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
        // Go `ResolveModuleNameResult.ResolvedModule` is `omitempty`: an unresolved name answers `{}`.
        assert_eq!(json::marshal(&r).unwrap(), "{}");

        // Static entries feed createProgram: "virtual" resolves to src/real.ts without any file named virtual.
        let main = dir.write(
            "src/main.ts",
            "import { real } from 'virtual';\nexport const x: string = real;\n",
        );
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
        let d =
            call(&s, "getSemanticDiagnostics", &format!("{{{sp},\"files\":[{}]}}", quote(&main)));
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
    });
}

// session_module_resolution_test.go TestResolveTypeReferenceDirectiveRejectsInvalidRequests
#[test]
fn resolve_type_reference_directive_rejects_invalid_requests() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("trd-invalid");
        let s = server(db, &dir.dir(), false);
        let resolver = json::marshal(&call(&s, "createModuleResolver", "{}")).unwrap();
        let unknown = resolver.parse::<u64>().unwrap() + 1;
        let name = r#""typeReferenceDirectiveName":"pkg""#;
        let file = r#""containingFile":"/src/index.ts""#;
        for (case, params, error) in [
            (
                "empty name",
                format!(r#"{{"resolver":{resolver},"typeReferenceDirectiveName":"",{file}}}"#),
                "typeReferenceDirectiveName is empty",
            ),
            (
                "missing containing file",
                format!(r#"{{"resolver":{resolver},{name}}}"#),
                "containingFile is empty",
            ),
            (
                "invalid mode",
                format!(r#"{{"resolver":{resolver},{name},{file},"resolutionMode":2}}"#),
                "invalid resolutionMode AMD",
            ),
            (
                "unknown resolver",
                format!(r#"{{"resolver":{unknown},{name},{file}}}"#),
                "module resolver",
            ),
            (
                "unknown snapshot",
                format!(r#"{{"resolver":{resolver},{name},{file},"snapshot":999}}"#),
                "snapshot",
            ),
            (
                "unknown in-progress snapshot",
                format!(r#"{{"resolver":{resolver},{name},{file},"inProgressSnapshot":999}}"#),
                "in-progress snapshot",
            ),
            (
                "conflicting snapshots",
                format!(
                    r#"{{"resolver":{resolver},{name},{file},"snapshot":999,"inProgressSnapshot":999}}"#
                ),
                "mutually exclusive",
            ),
        ] {
            let e = call_err(&s, "resolveTypeReferenceDirective", &params);
            assert!(e.contains(error), "{case}: {e}");
        }
    });
}

#[test]
fn resolve_type_reference_directive_from_type_roots() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("trd");
        dir.write(
            "types/pkg/package.json",
            r#"{"name":"@types/pkg","version":"1.0.0","types":"index.d.ts"}"#,
        );
        let index = dir.write("types/pkg/index.d.ts", "export {};");
        let s = server(db, &dir.dir(), false);
        let resolver = call(
            &s,
            "createModuleResolver",
            &format!(
                r#"{{"compilerOptions":{{"typeRoots":[{}],"traceResolution":true}},"moduleResolutions":{{"fallback":"unresolved","entries":[]}}}}"#,
                quote(&dir.path("types"))
            ),
        );
        let request = |name: &str| {
            call(
                &s,
                "resolveTypeReferenceDirective",
                &format!(
                    r#"{{"resolver":{},"typeReferenceDirectiveName":"{name}","containingFile":"src/index.ts"}}"#,
                    json::marshal(&resolver).unwrap()
                ),
            )
        };
        let r = request("pkg");
        assert_eq!(str_of(get(&r, "resolvedTypeReferenceDirective.resolvedFileName")), index);
        assert_eq!(get(&r, "resolvedTypeReferenceDirective.primary"), &Value::Bool(true));
        assert!(json::marshal(get(&r, "trace")).unwrap().contains("successfully resolved"));
        let r = request("missing");
        assert!(
            matches!(&r, Value::Object(o) if !o.contains_key("resolvedTypeReferenceDirective"))
        );
        assert!(json::marshal(get(&r, "trace")).unwrap().contains("was not resolved"));
    });
}

// Go decodes createModuleResolver's options as `core.CompilerOptions`, so path options are not rooted against the
// session directory. Expected answers were recorded from the pinned Go server.
#[test]
fn create_module_resolver_keeps_path_options_as_sent() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("mr-unrooted");
        let alias = dir.write("proj/lib/alias.ts", "export const a = 1;");
        let generated = dir.write("proj/generated/gen.ts", "export const g = 2;");
        dir.write("proj/types/pkg/index.d.ts", "export {};");
        let s = server(db, &dir.dir(), false);
        let resolver = |options: &str| {
            let id =
                call(&s, "createModuleResolver", &format!(r#"{{"compilerOptions":{options}}}"#));
            json::marshal(&id).unwrap()
        };
        let module = |resolver: &str, name: &str| {
            format!(
                r#"{{"resolver":{resolver},"moduleName":"{name}","containingDirectory":{}}}"#,
                quote(&dir.path("proj/src"))
            )
        };
        let paths = r#""paths":{"@a/*":["lib/*"]}"#;

        let r = resolver(&format!(r#"{{{paths},"pathsBasePath":{}}}"#, quote(&dir.path("proj"))));
        let found = call(&s, "resolveModuleName", &module(&r, "@a/alias"));
        assert_eq!(str_of(get(&found, "resolvedModule.resolvedFileName")), alias);
        for (base, error) in [
            ("proj", r#"panic: vfs: path "proj/lib" is not absolute"#),
            ("${configDir}/proj", r#"panic: vfs: path "${configDir}/proj/lib" is not absolute"#),
        ] {
            let r = resolver(&format!(r#"{{{paths},"pathsBasePath":"{base}"}}"#));
            assert_eq!(call_err(&s, "resolveModuleName", &module(&r, "@a/alias")), error, "{base}");
        }

        let r = resolver(r#"{"typeRoots":["proj/types"]}"#);
        let e = call_err(
            &s,
            "resolveTypeReferenceDirective",
            &format!(
                r#"{{"resolver":{r},"typeReferenceDirectiveName":"pkg","containingFile":{}}}"#,
                quote(&dir.path("proj/src/main.ts"))
            ),
        );
        assert_eq!(e, r#"panic: vfs: path "proj/types" is not absolute"#);

        let rooted =
            format!("[{},{}]", quote(&dir.path("proj/src")), quote(&dir.path("proj/generated")));
        let r = resolver(&format!(r#"{{"rootDirs":{rooted}}}"#));
        let found = call(&s, "resolveModuleName", &module(&r, "./gen"));
        assert_eq!(str_of(get(&found, "resolvedModule.resolvedFileName")), generated);
        let r = resolver(r#"{"rootDirs":["proj/src","proj/generated"]}"#);
        let missing = call(&s, "resolveModuleName", &module(&r, "./gen"));
        assert_eq!(json::marshal(&missing).unwrap(), "{}");
    });
}

// A program build that panics on an unrooted typeRoots entry crashes Go's server. tsrs answers the panic as an error,
// and must release the callback resolver's in-progress context: its resolver refers to the failed loader's host.
#[test]
fn failed_program_build_releases_callback_resolution_context() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("mr-unrooted-cb");
        dir.write("types/pkg/index.d.ts", "export {};");
        // The client resolves "cb" to a file whose type reference then fails, so the callback sees the context first.
        let target =
            dir.write("src/cb.ts", "/// <reference types=\"pkg\" />\nexport const t = 1;\n");
        let main = dir.write("src/main.ts", "import { t } from 'cb';\nexport const y = t;\n");
        let s = server(db, &dir.dir(), false);
        let conn = Arc::new(FakeConn { target, calls: Mutex::new(Vec::new()) });
        s.set_connection(Arc::<FakeConn>::clone(&conn));
        let resolver = call(
            &s,
            "createModuleResolver",
            r#"{"compilerOptions":{"module":199,"moduleResolution":99,"typeRoots":["types"]},"resolveModuleNameCallback":"resolveCb"}"#,
        );
        let resolver = json::marshal(&resolver).unwrap();
        let program = |options: &str| {
            format!(
                r#"{{"createPrograms":[{{"rootFiles":[{}],"compilerOptions":{{"module":199,"moduleResolution":99}}{options}}}]}}"#,
                quote(&main)
            )
        };
        let e = call_err(
            &s,
            "createSnapshot",
            &program(&format!(r#","options":{{"moduleResolver":{resolver}}}"#)),
        );
        assert_eq!(e, r#"panic: vfs: path "types" is not absolute"#);
        let calls = conn.calls.lock().unwrap().clone();
        let (_, params) = calls.first().expect("callback for cb");
        let context = num_of(get(&json::unmarshal(params).unwrap(), "inProgressSnapshot"));
        let e = call_err(
            &s,
            "resolveModuleName",
            &format!(
                r#"{{"resolver":{resolver},"moduleName":"pkg","containingDirectory":{},"inProgressSnapshot":{context}}}"#,
                quote(&dir.path("src"))
            ),
        );
        assert_eq!(e, format!("api: client error: in-progress snapshot {context} not found"));
        call(&s, "createSnapshot", &program(""));
    });
}

/// Creates a module resolver from inside the client's `resolveModuleName` callback, as a sync-mode client can.
struct NestedConn {
    session: std::sync::Weak<Session>,
    nested: Mutex<Option<String>>,
}

impl ClientConn for NestedConn {
    fn call(&self, _method: &str, _params: &str) -> ApiResult<String> {
        let mut nested = self.nested.lock().unwrap();
        if nested.is_none() {
            let Response::Json(resolver) = self.session.upgrade().unwrap().handle_nested_request(
                "createModuleResolver",
                r#"{"compilerOptions":{"moduleResolution":100},"moduleResolutions":{"fallback":"unresolved","entries":[{"moduleName":"foo","result":{"resolvedFileName":"/virtual/some/dir/foo.ts","packageId":{"name":"pkgname","subModuleName":"sub","version":"1.2.3","peerDependencies":""}}}]}}"#
                    .as_bytes(),
                1,
            )?
            else {
                panic!("createModuleResolver answers with JSON")
            };
            *nested = Some(resolver);
        }
        Ok("null".to_string())
    }
}

// The outer request's arena region is freed when it ends. A resolver that the nested request created stays usable.
#[test]
fn a_resolver_created_in_a_callback_outlives_the_outer_request() {
    // Freed memory is overwritten, so a resolver left in it cannot answer.
    if !crate::isolated::in_child_with_env(
        "module_resolution_test::a_resolver_created_in_a_callback_outlives_the_outer_request",
        &[("TSRS_ARENA_POISON", "1")],
    ) {
        return;
    }
    let dir = TempDir::new("mr-nested");
    let s = session(&dir.dir(), false);
    let conn = Arc::new(NestedConn { session: Arc::downgrade(&s), nested: Mutex::new(None) });
    s.set_connection(Arc::<NestedConn>::clone(&conn));
    let outer = call(
        &s,
        "createModuleResolver",
        r#"{"compilerOptions":{},"resolveModuleNameCallback":"resolveCb"}"#,
    );
    let resolve = |resolver: &str, name: &str| {
        call(
            &s,
            "resolveModuleName",
            &format!(
                r#"{{"resolver":{resolver},"moduleName":"{name}","containingDirectory":"/a"}}"#
            ),
        )
    };
    resolve(&json::marshal(&outer).unwrap(), "x");
    let nested = conn.nested.lock().unwrap().clone().expect("the callback ran");
    for i in 0..20 {
        call(
            &s,
            "parseJsonConfigFileContent",
            &format!(
                r#"{{"json":{{"compilerOptions":{{"paths":{{"k{i}{}":["{}"]}}}}}},"configFileName":"/a/tsconfig.json"}}"#,
                "y".repeat(300),
                "v".repeat(400)
            ),
        );
        let found = resolve(&nested, "foo");
        assert_eq!(
            str_of(get(&found, "resolvedModule.resolvedFileName")),
            "/virtual/some/dir/foo.ts"
        );
        assert_eq!(str_of(get(&found, "resolvedModule.packageId.name")), "pkgname");
    }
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
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("custom_module_resolution_rewrite");
        let root = dir.write(
            "src/a.ts",
            "import { b } from './b.ts'; import { c } from './c.ts'; export const a = b + c;",
        );
        let static_target = dir.write("src/b.ts", "export const b = 1;");
        let callback_target = dir.write("src/c.ts", "export const c = 2;");
        let s = server(db, &dir.dir(), false);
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
            &format!(
                r#"{{"snapshot":{snapshot},"project":{},"files":[{}]}}"#,
                project,
                quote(&root)
            ),
        );
        assert_eq!(diagnostics, Value::Array(vec![]), "{}", json::marshal(&diagnostics).unwrap());
        let calls = conn.calls.lock().unwrap();
        assert!(calls.iter().any(|(_, p)| p.contains("\"moduleName\":\"./c.ts\"")));
    });
}

#[test]
fn callback_module_resolver_calls_client() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("mrcb");
        let target = dir.write("lib/target.ts", "export const t = 1;");
        let main = dir.write("main.ts", "import { t } from 'cb';\nexport const y = t;\n");
        let s = server(db, &dir.dir(), false);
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
        let names = call(
            &s,
            "getSourceFileNames",
            &format!("{{\"snapshot\":{snap},\"project\":{project}}}"),
        );
        assert!(json::marshal(&names).unwrap().contains(&target));
        let calls = conn.calls.lock().unwrap().clone();
        let cb = calls
            .iter()
            .find(|(_, p)| p.contains("\"moduleName\":\"cb\""))
            .expect("callback for cb");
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
    });
}

// session_module_resolution_test.go:109. A resolver created for a config resolves with that config's content mapper
// extensions and includes (an unclaimed file falls back to its declaration file); one without a config uses the union
// of the snapshot's extensions.
#[test]
fn content_mapper_module_resolver_project_context() {
    tsrs_compiler::with_session(|db| {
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
        dir.write("c/x.d.blob.toml.ts", "export {};");
        dir.write(
            "node_modules/mapper/package.json",
            r#"{
			"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"]}}
		}"#,
        );
        let fs: Arc<dyn tsrs_vfs::FS> = Arc::new(tsrs_vfs::bundled::wrap_fs(tsrs_vfs::osvfs::fs()));
        let s = tsrs_api::Session::new_server(
            db,
            tsrs_api::SessionOptions {
                cwd: dir.dir(),
                default_library_path: tsrs_vfs::bundled::lib_path(),
                fs,
                binary_responses: false,
                run_external_code: true,
                content_mapper_spawner: None,
            },
        );
        let r = call(
            &s,
            "createSnapshot",
            &format!(r#"{{"openProjects":[{},{}]}}"#, quote(&a), quote(&b)),
        );
        let snap = json::marshal(get(&r, "snapshot")).unwrap();
        for (config_path, directory, extension, expected) in [
            (a.clone(), dir.path("b"), ".blob.toml", dir.path("b/x.blob.toml")),
            (a, dir.path("c"), ".d.blob.toml.ts", dir.path("c/x.d.blob.toml.ts")),
            (b, dir.path("b"), ".toml", dir.path("b/x.blob.toml")),
            (String::new(), dir.path("c"), ".blob.toml", dir.path("c/x.blob.toml")),
        ] {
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
            assert_eq!(
                str_of(get(&result, "resolvedModule.resolvedFileName")),
                expected,
                "{directory}"
            );
        }
    });
}
