use crate::common::*;
use tsrs_core::json::{self, Value};

fn arr(v: &Value) -> &Vec<Value> {
    match v {
        Value::Array(a) => a,
        _ => panic!("not an array: {}", json::marshal(v).unwrap()),
    }
}

fn create_program(s: &tsrs_api::Session<'_>, roots: &[String], options: &str) -> (u64, u64) {
    let roots: Vec<String> = roots.iter().map(|r| quote(r)).collect();
    let r = call(
        s,
        "createSnapshot",
        &format!(
            "{{\"createPrograms\":[{{\"rootFiles\":[{}],\"compilerOptions\":{options}}}]}}",
            roots.join(",")
        ),
    );
    let snapshot = match get(&r, "snapshot") {
        Value::Number(n) => *n as u64,
        v => panic!("{v:?}"),
    };
    let id = str_of(get(&r, "operation.createdPrograms.0")).to_string();
    let project = arr(get(&r, "projects"))
        .iter()
        .find(|p| str_of(get(p, "id")) == id)
        .expect("created program's project");
    (snapshot, num_of(get(project, "handle")))
}

#[test]
fn api_raw_compiler_options_resolve_against_server_directory() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("raw_options");
        dir.write("src/a.ts", "export const a = 1;\n");
        let s = server(db, &dir.dir(), false);
        let response = call(
            &s,
            "createSnapshot",
            r#"{"createPrograms":[{"rootFiles":["src/a.ts"],"compilerOptions":{"noLib":true,"outDir":"dist","rootDirs":["src","${configDir}/generated"],"tsBuildInfoFile":"cache/build.tsbuildinfo"}}]}"#,
        );
        let project = get(&response, "projects.0");
        assert!(matches!(project, Value::Object(o) if !o.contains_key("configFileName")));
        assert_eq!(str_of(get(project, "parsedCommandLine.options.outDir")), dir.path("dist"));
        assert_eq!(
            get(project, "parsedCommandLine.options.rootDirs"),
            &Value::Array(vec![
                Value::String(dir.path("src")),
                Value::String(dir.path("generated")),
            ])
        );
        assert_eq!(
            str_of(get(project, "parsedCommandLine.options.tsBuildInfoFile")),
            dir.path("cache/build.tsbuildinfo")
        );
    });
}

#[test]
fn create_snapshot_resolves_paths_relative_to_parsed_config_directory() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("parsed_paths_base_path");
        let main =
            dir.write("project/main.ts", "import { x } from \"lib\"; export const y: number = x;");
        let lib = dir.write("project/types/lib.d.ts", "export declare const x: number;");
        dir.write("somewhere-else/marker", "");
        let project_dir = dir.path("project");
        let s = server(db, &dir.path("somewhere-else"), false);

        let config = r#"{"compilerOptions":{"module":"esnext","moduleResolution":"bundler","noLib":true,"types":[],"paths":{"lib":["./types/lib.d.ts"]}}}"#;
        let parsed = call(
            &s,
            "parseJsonConfigFileContent",
            &format!("{{\"json\":{config},\"configDirectory\":{}}}", quote(&project_dir)),
        );
        assert_eq!(str_of(get(&parsed, "options.pathsBasePath")), project_dir);

        let encoded_options = json::marshal(get(&parsed, "options")).unwrap();
        let (snapshot, project) = create_program(&s, &[main], &encoded_options);
        let names = call(
            &s,
            "getSourceFileNames",
            &format!(r#"{{"snapshot":{snapshot},"project":{project}}}"#),
        );
        assert!(arr(&names).iter().any(|name| str_of(name) == lib));
    });
}

#[test]
fn create_program_reports_non_composite_project_reference_without_config_file() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("synthetic_project_reference");
        let root = dir.write("src/index.ts", "export const x = 1;");
        let referenced =
            dir.write("lib/tsconfig.json", r#"{ "compilerOptions": { "strict": true } }"#);
        dir.write("lib/a.ts", "export const a = 1;");
        let s = server(db, &dir.dir(), false);

        let response = call(
            &s,
            "createSnapshot",
            &format!(
                r#"{{"createPrograms":[{{"rootFiles":[{}],"compilerOptions":{{"noLib":true}},"options":{{"projectReferences":[{{"path":{},"originalPath":"../lib"}}]}}}}]}}"#,
                quote(&root),
                quote(&referenced)
            ),
        );
        let snapshot = match get(&response, "snapshot") {
            Value::Number(n) => *n as u64,
            value => panic!("{value:?}"),
        };
        let project =
            project_handle(&s, snapshot, str_of(get(&response, "operation.createdPrograms.0")));
        let diagnostics = call(
            &s,
            "getProgramDiagnostics",
            &format!(r#"{{"snapshot":{snapshot},"project":{project}}}"#),
        );
        let codes: Vec<&Value> = arr(&diagnostics).iter().map(|d| get(d, "code")).collect();
        assert_eq!(codes, [&Value::Number(6306.0)]);
        let diagnostic = &arr(&diagnostics)[0];
        assert_eq!(get(diagnostic, "pos"), &Value::Number(-1.0));
        assert_eq!(get(diagnostic, "end"), &Value::Number(-1.0));
        assert!(
            matches!(diagnostic, Value::Object(o) if !o.contains_key("fileName") && !o.contains_key("startPosition") && !o.contains_key("endPosition"))
        );
    });
}

#[test]
fn create_program_diagnostics_emit_release() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("prog");
        let a = dir.write(
            "src/a.ts",
            "export const a: number = 'x';\nexport function f(x: string) { return x.length; }\n",
        );
        let s = server(db, &dir.dir(), false);
        let (snap, project) = create_program(
            &s,
            std::slice::from_ref(&a),
            &format!(
                "{{\"strict\":true,\"target\":9,\"outDir\":{},\"declaration\":true}}",
                quote(&dir.path("out"))
            ),
        );
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");

        let names = call(&s, "getSourceFileNames", &format!("{{{sp}}}"));
        assert!(arr(&names).iter().any(|n| str_of(n) == a), "{}", json::marshal(&names).unwrap());
        assert!(arr(&names).iter().any(|n| str_of(n).ends_with("lib.es2022.d.ts")));

        let syn =
            call(&s, "getSyntacticDiagnostics", &format!("{{{sp},\"files\":[{}]}}", quote(&a)));
        assert_eq!(syn, Value::Array(vec![]));
        let sem =
            call(&s, "getSemanticDiagnostics", &format!("{{{sp},\"files\":[{}]}}", quote(&a)));
        let d = &arr(&sem)[0];
        assert_eq!(get(d, "code"), &Value::Number(2322.0));
        assert_eq!(str_of(get(d, "fileName")), a);
        assert_eq!(get(d, "startPosition.line"), &Value::Number(0.0));
        assert_eq!(get(d, "pos"), &Value::Number(13.0));
        let all = call(&s, "getSemanticDiagnostics", &format!("{{{sp}}}"));
        assert_eq!(arr(&all).len(), 1);
        assert_eq!(call(&s, "getProgramDiagnostics", &format!("{{{sp}}}")), Value::Array(vec![]));
        assert_eq!(call(&s, "getGlobalDiagnostics", &format!("{{{sp}}}")), Value::Array(vec![]));

        let out = call(&s, "emitToString", &format!("{{{sp}}}"));
        assert_eq!(get(&out, "emitSkipped"), &Value::Bool(false));
        let files = arr(get(&out, "outputFiles"));
        let names: Vec<&str> = files.iter().map(|f| str_of(get(f, "fileName"))).collect();
        assert_eq!(names, vec![dir.path("out/a.d.ts"), dir.path("out/a.js")]);
        assert!(
            str_of(get(&files[1], "text")).contains("export function f(x) {"),
            "{}",
            str_of(get(&files[1], "text"))
        );
        assert!(
            str_of(get(&files[0], "text"))
                .contains("export declare function f(x: string): number;")
        );
        assert_eq!(str_of(get(&files[1], "sourceFileName")), a);

        let js = call(&s, "getJavaScriptEmit", &format!("{{{sp},\"files\":[{}]}}", quote(&a)));
        assert_eq!(arr(get(&js, "outputFiles")).len(), 1);
        let e = call_err(&s, "getJavaScriptEmit", &format!("{{{sp}}}"));
        assert!(e.contains("files is required"), "{e}");

        // Write-through emit follows compiler options (no TSRS_EMIT gate).
        let w = call(&s, "emit", &format!("{{{sp}}}"));
        assert_eq!(arr(get(&w, "emittedFiles")).len(), 2);
        assert_eq!(
            arr(get(&w, "emittedFilesContents")).len(),
            0,
            "write-through emit has no in-memory contents"
        );
        assert!(std::path::Path::new(&dir.path("out/a.js")).exists());
        assert!(
            std::fs::read_to_string(dir.path("out/a.d.ts"))
                .unwrap()
                .contains("declare const a: number")
        );

        let e = call_err(
            &s,
            "getSemanticDiagnostics",
            &format!("{{\"snapshot\":{snap},\"project\":4294967295}}"),
        );
        assert!(e.starts_with("api: client error: project 4294967295 not found"), "{e}");
        assert_eq!(call(&s, "release", &format!("{{\"snapshot\":{snap}}}")), Value::Bool(true));
        let e = call_err(&s, "getSourceFileNames", &format!("{{{sp}}}"));
        assert_eq!(e, format!("api: client error: snapshot {snap} not found"));
        let e = call_err(&s, "release", &format!("{{\"snapshot\":{snap}}}"));
        assert!(e.contains("not found"), "{e}");
    });
}

#[test]
fn no_emit_option_skips_emit() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("noemit");
        let a = dir.write("a.ts", "export const a = 1;\n");
        let s = server(db, &dir.dir(), false);
        let (snap, project) = create_program(&s, &[a], "{\"noEmit\":true}");
        let out =
            call(&s, "emitToString", &format!("{{\"snapshot\":{snap},\"project\":{project}}}"));
        // Go HandleNoEmitOptions: whole-program noEmit returns an empty, non-skipped result.
        assert_eq!(get(&out, "emitSkipped"), &Value::Bool(false));
        assert_eq!(arr(get(&out, "outputFiles")).len(), 0);
        // Selected-file emit forces emit regardless of noEmit (Go ForceEmit: true).
        let a = dir.path("a.ts");
        let js = call(
            &s,
            "getJavaScriptEmit",
            &format!("{{\"snapshot\":{snap},\"project\":{},\"files\":[{}]}}", project, quote(&a)),
        );
        assert_eq!(arr(get(&js, "outputFiles")).len(), 1);
    });
}

#[test]
fn configured_project_update_and_retained_old_snapshot() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("cfgproj");
        let cfg = dir.write(
            "tsconfig.json",
            r#"{ "compilerOptions": { "strict": true, "noEmit": true }, "include": ["*.ts"] }"#,
        );
        let a = dir.write("a.ts", "export const a: number = 1;\n");
        let s = server(db, &dir.dir(), true);
        let r = call(&s, "createSnapshot", &format!("{{\"openProjects\":[{}]}}", quote(&cfg)));
        let snap1 = match get(&r, "snapshot") {
            Value::Number(n) => *n as u64,
            _ => unreachable!(),
        };
        let project_id = str_of(get(&r, "projects.0.id")).to_string();
        let project = num_of(get(&r, "projects.0.handle"));
        assert_eq!(str_of(get(&r, "projects.0.configFileName")), cfg);
        assert_eq!(get(&r, "projects.0.parsedCommandLine.options.strict"), &Value::Bool(true));
        assert!(
            matches!(get(&r, "projects.0"), Value::Object(o) if !o.contains_key("rootFiles") && !o.contains_key("compilerOptions"))
        );

        let dp = call(
            &s,
            "getDefaultProjectForFile",
            &format!("{{\"snapshot\":{snap1},\"file\":{}}}", quote(&a)),
        );
        assert_eq!(str_of(get(&dp, "id")), project_id);
        assert_eq!(num_of(get(&dp, "handle")), project);
        let sp1 = format!("\"snapshot\":{snap1},\"project\":{project}");
        assert_eq!(call(&s, "getSemanticDiagnostics", &format!("{{{sp1}}}")), Value::Array(vec![]));

        // Change the file on disk and notify; the old snapshot stays valid and unchanged.
        std::fs::write(&a, "export const a: number = 'no';\n").unwrap();
        let r2 = call(
            &s,
            "updateSnapshot",
            &format!(
                "{{\"snapshot\":{snap1},\"changes\":{{\"ensurePrograms\":true,\"fileNotifications\":{{\"changed\":[{}]}}}}}}",
                quote(&a)
            ),
        );
        let snap2 = match get(&r2, "snapshot") {
            Value::Number(n) => *n as u64,
            _ => unreachable!(),
        };
        assert_ne!(snap1, snap2);
        let changed = match get(&r2, "changes.changedProjects") {
            Value::Object(o) => get(o.get(&project_id).expect("project changes"), "changedFiles"),
            v => panic!("{v:?}"),
        };
        assert_eq!(arr(changed).len(), 1);
        let sp2 = format!("\"snapshot\":{snap2},\"project\":{project}");
        assert_eq!(arr(&call(&s, "getSemanticDiagnostics", &format!("{{{sp2}}}"))).len(), 1);
        assert_eq!(call(&s, "getSemanticDiagnostics", &format!("{{{sp1}}}")), Value::Array(vec![]));

        // An update with no project changes omits `changes` (Go `omitempty`, json/v2: `{}` is empty); parity f703.
        let r3 = call(&s, "updateSnapshot", &format!("{{\"snapshot\":{snap2}}}"));
        let Value::Object(o3) = &r3 else { unreachable!() };
        assert!(o3.get("changes").is_none(), "{}", tsrs_core::json::marshal(&r3).unwrap());
        call(
            &s,
            "release",
            &format!(
                "{{\"snapshot\":{}}}",
                match get(&r3, "snapshot") {
                    Value::Number(n) => *n as u64,
                    _ => unreachable!(),
                }
            ),
        );

        // Releasing the newer snapshot leaves the old one usable; a second session cannot use these handles.
        call(&s, "release", &format!("{{\"snapshot\":{snap2}}}"));
        assert_eq!(call(&s, "getSemanticDiagnostics", &format!("{{{sp1}}}")), Value::Array(vec![]));
        let other = server(db, &dir.dir(), true);
        let e = call_err(&other, "getSemanticDiagnostics", &format!("{{{sp1}}}"));
        assert!(e.contains("not found"), "{e}");
        s.close();
        let e = call_err(&s, "getSemanticDiagnostics", &format!("{{{sp1}}}"));
        assert!(e.contains("session is closed"), "{e}");
    });
}

#[test]
fn bundled_library_diagnostics_follow_global_augmentations() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("libcheck");
        let cfg = dir.write(
            "tsconfig.json",
            r#"{"compilerOptions":{"target":"es5","strict":true,"lib":["es5"],"types":[]},"files":["a.ts"]}"#,
        );
        let a = dir.write("a.ts", "export const list: number[] = [1];\n");
        let s = server(db, &dir.dir(), true);
        let first = call(&s, "createSnapshot", &format!("{{\"openProjects\":[{}]}}", quote(&cfg)));
        let original = num_of(get(&first, "snapshot"));
        let project = num_of(get(&first, "projects.0.handle"));
        let check = |snapshot: u64| {
            call(
                &s,
                "getSemanticDiagnostics",
                &format!(r#"{{"snapshot":{snapshot},"project":{project}}}"#),
            )
        };
        let edit = |snapshot: u64, text: &str| {
            std::fs::write(&a, text).unwrap();
            let updated = call(
                &s,
                "updateSnapshot",
                &format!(
                    r#"{{"snapshot":{snapshot},"changes":{{"ensurePrograms":true,"fileNotifications":{{"changed":[{}]}}}}}}"#,
                    quote(&a)
                ),
            );
            num_of(get(&updated, "snapshot"))
        };
        assert_eq!(check(original), Value::Array(vec![]));
        let clean = edit(original, "export const b = 123;\n");
        assert_eq!(check(clean), Value::Array(vec![]));
        let conflict = edit(
            clean,
            "export {}; declare global { interface Array<T> { readonly length: number } }\n",
        );
        let diagnostics = check(conflict);
        let files: Vec<_> = arr(&diagnostics)
            .iter()
            .map(|d| {
                assert_eq!(num_of(get(d, "code")), 2687);
                str_of(get(d, "fileName")).rsplit('/').next().unwrap()
            })
            .collect();
        assert_eq!(files, ["a.ts", "lib.es5.d.ts"]);
        let restored = edit(conflict, "export const result = [1].length;\n");
        assert_eq!(check(restored), Value::Array(vec![]));
        assert_eq!(check(conflict), diagnostics);
        assert_eq!(check(original), Value::Array(vec![]));
    });
}

#[test]
fn malformed_snapshot_params_are_bounded_errors() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("bad");
        let s = server(db, &dir.dir(), false);
        let e = call_err(&s, "createSnapshot", r#"{"createPrograms":[null]}"#);
        assert!(e.contains("createPrograms[0] must not be null"), "{e}");
        let e = call_err(
            &s,
            "createSnapshot",
            r#"{"createPrograms":[{"rootFiles":[],"compilerOptions":{"target":"es5"}}]}"#,
        );
        assert!(e.starts_with("api: invalid request"), "{e}");
        let e = call_err(
            &s,
            "createSnapshot",
            r#"{"reconfigurePrograms":[{"id":"bogus","rootFiles":[],"compilerOptions":{}}]}"#,
        );
        // Go: project.SyntheticProjectID's decoder rejects it while decoding the params (invalid request).
        assert!(
            e.starts_with("api: invalid request:")
                && e.ends_with("invalid synthetic project ID: bogus"),
            "{e}"
        );
        let e = call_err(&s, "updateSnapshot", r#"{"snapshot":12345}"#);
        assert!(e.contains("snapshot 12345 not found"), "{e}");
        let e = call_err(&s, "release", r#"{"snapshot":0}"#);
        assert!(e.contains("empty handle"), "{e}");
    });
}

#[test]
fn remaining_diagnostic_kinds_and_declaration_emit() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("diagkinds");
        // Duplicate block-scoped declaration is a bind diagnostic; a private name in an exported signature is a
        // declaration emit diagnostic.
        let a = dir.write(
        "a.ts",
        "let x = 1;\nlet x = 2;\nclass Hidden {}\nexport function g() { return new Hidden(); }\n",
    );
        let s = server(db, &dir.dir(), false);
        let (snap, project) = create_program(
            &s,
            std::slice::from_ref(&a),
            "{\"declaration\":true,\"isolatedDeclarations\":true}",
        );
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");
        let bind = call(&s, "getBindDiagnostics", &format!("{{{sp},\"files\":[{}]}}", quote(&a)));
        assert!(
            arr(&bind).iter().any(|d| get(d, "code") == &Value::Number(2451.0)),
            "{}",
            json::marshal(&bind).unwrap()
        );
        let decl =
            call(&s, "getDeclarationDiagnostics", &format!("{{{sp},\"files\":[{}]}}", quote(&a)));
        assert!(!arr(&decl).is_empty(), "expected declaration diagnostics");
        let sugg =
            call(&s, "getSuggestionDiagnostics", &format!("{{{sp},\"files\":[{}]}}", quote(&a)));
        assert!(matches!(sugg, Value::Null | Value::Array(_)));
        assert_eq!(
            call(&s, "getConfigFileParsingDiagnostics", &format!("{{{sp}}}")),
            Value::Array(vec![])
        );
        let dts = call(&s, "getDeclarationEmit", &format!("{{{sp},\"files\":[{}]}}", quote(&a)));
        let files = arr(get(&dts, "outputFiles"));
        assert_eq!(files.len(), 1);
        assert!(str_of(get(&files[0], "fileName")).ends_with("a.d.ts"));
        let e = call_err(
            &s,
            "getDeclarationEmit",
            &format!("{{{sp},\"files\":[{}]}}", quote(&dir.path("missing.ts"))),
        );
        assert!(e.contains("source file not found"), "{e}");
    });
}

#[test]
fn config_file_parsing_diagnostics_round_trip() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("cfgdiag");
        let a = dir.write("a.ts", "export {};\n");
        let s = server(db, &dir.dir(), false);
        let r = call(
            &s,
            "createSnapshot",
            &format!(
                "{{\"createPrograms\":[{{\"rootFiles\":[{}],\"compilerOptions\":{{}},\"options\":{{\"configFileParsingDiagnostics\":[{{\"pos\":0,\"end\":0,\"code\":5023,\"category\":1,\"text\":\"Unknown compiler option 'x'.\"}}]}}}}]}}",
                quote(&a)
            ),
        );
        let snap = match get(&r, "snapshot") {
            Value::Number(n) => *n as u64,
            _ => unreachable!(),
        };
        let project = project_handle(&s, snap, str_of(get(&r, "operation.createdPrograms.0")));
        let d = call(
            &s,
            "getConfigFileParsingDiagnostics",
            &format!("{{\"snapshot\":{snap},\"project\":{project}}}"),
        );
        assert_eq!(get(&d, "0.code"), &Value::Number(5023.0));
        assert_eq!(str_of(get(&d, "0.text")), "Unknown compiler option 'x'.");
    });
}

// session_apistate_test.go: TestOpenProjectsWithCircularExtendsReportCircularity
#[test]
fn open_projects_with_circular_extends_report_circularity() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("circular_extends");
        let first = dir.write("p1/tsconfig.json", r#"{ "extends": "../shared/base.json" }"#);
        let second = dir.write("p2/tsconfig.json", r#"{ "extends": "../shared/base.json" }"#);
        dir.write("shared/base.json", r#"{ "extends": "../p2/tsconfig.json" }"#);
        dir.write("p1/a.ts", "export const a = 1;");
        dir.write("p2/b.ts", "export const b = 1;");
        let s = server(db, &dir.dir(), false);

        call(&s, "createSnapshot", &format!(r#"{{"openProjects":[{}]}}"#, quote(&first)));
        let response =
            call(&s, "createSnapshot", &format!(r#"{{"openProjects":[{}]}}"#, quote(&second)));
        let snapshot = get(&response, "snapshot");
        let project = arr(get(&response, "projects"))
        .iter()
        .find(|project| {
            matches!(project, Value::Object(fields) if matches!(fields.get("configFileName"), Some(Value::String(file)) if file == &second))
        })
        .expect("second configured project");
        let diagnostics = call(
            &s,
            "getConfigFileParsingDiagnostics",
            &format!(
                r#"{{"snapshot":{},"project":{}}}"#,
                json::marshal(snapshot).unwrap(),
                num_of(get(project, "handle"))
            ),
        );
        let codes: Vec<Value> =
            arr(&diagnostics).iter().map(|diagnostic| get(diagnostic, "code").clone()).collect();
        assert_eq!(codes, [Value::Number(18000.0)]);
    });
}

#[test]
fn config_file_names_and_source_file_metadata() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("meta");
        let base = dir.write("base.json", r#"{ "compilerOptions": { "strict": true } }"#);
        let cfg = dir.write("tsconfig.json", r#"{ "extends": "./base.json", "compilerOptions": { "noEmit": true, "module": "nodenext" }, "include": ["*.mts"] }"#);
        let a = dir.write("a.mts", "export {};\n");
        let s = server(db, &dir.dir(), false);
        let r = call(&s, "createSnapshot", &format!("{{\"openProjects\":[{}]}}", quote(&cfg)));
        let snap = match get(&r, "snapshot") {
            Value::Number(n) => *n as u64,
            _ => unreachable!(),
        };
        let project = num_of(get(&r, "projects.0.handle"));
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");
        let names = call(&s, "getConfigFileNames", &format!("{{{sp}}}"));
        assert_eq!(names, Value::Array(vec![Value::String(cfg), Value::String(base)]));
        let m = call(&s, "getSourceFileMetadata", &format!("{{{sp},\"file\":{}}}", quote(&a)));
        assert_eq!(get(&m, "isDefaultLibrary"), &Value::Bool(false));
        assert_eq!(get(&m, "impliedNodeFormat"), &Value::Number(99.0));
        let names = call(&s, "getSourceFileNames", &format!("{{{sp}}}"));
        let lib = arr(&names)
            .iter()
            .map(|n| str_of(n).to_string())
            .find(|n| n.contains("lib."))
            .expect("a lib file");
        let m = call(&s, "getSourceFileMetadata", &format!("{{{sp},\"file\":{}}}", quote(&lib)));
        assert_eq!(get(&m, "isDefaultLibrary"), &Value::Bool(true));
        assert_eq!(
            call(
                &s,
                "getSourceFileMetadata",
                &format!("{{{sp},\"file\":{}}}", quote(&dir.path("zz.ts")))
            ),
            Value::Null
        );

        // Synthetic programs have no config file.
        let (snap2, p2) = create_program(&s, &[a], "{}");
        assert_eq!(
            call(&s, "getConfigFileNames", &format!("{{\"snapshot\":{snap2},\"project\":{p2}}}")),
            Value::Array(vec![])
        );
    });
}

#[test]
fn no_emit_on_error_reports_diagnostics_without_output() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("noemitonerror");
        let a = dir.write("a.ts", "export const a: number = 'x';\n");
        let s = server(db, &dir.dir(), false);
        let (snap, project) = create_program(
            &s,
            &[a],
            &format!("{{\"noEmitOnError\":true,\"outDir\":{}}}", quote(&dir.path("out"))),
        );
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");
        let out = call(&s, "emit", &format!("{{{sp}}}"));
        assert_eq!(get(&out, "emitSkipped"), &Value::Bool(true));
        assert_eq!(get(&out, "diagnostics.0.code"), &Value::Number(2322.0));
        assert!(!std::path::Path::new(&dir.path("out/a.js")).exists());
        let out = call(&s, "emitToString", &format!("{{{sp}}}"));
        assert_eq!(get(&out, "emitSkipped"), &Value::Bool(true));
    });
}

/// session.go `handleEmit`, `emitToOutput` and `transpileOutput` run under the request's context: once it is
/// cancelled, emit writes nothing and the request fails with the context's error (Go's `emitProgram`).
#[test]
fn cancelled_request_writes_no_emit_output() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("cancelled-emit");
        let a = dir.write("a.ts", "export const a = 1;\n");
        let s = server(db, &dir.dir(), false);
        let (snap, project) =
            create_program(&s, &[a], &format!("{{\"outDir\":{}}}", quote(&dir.path("out"))));
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");
        let (ctx, cancel) = tsrs_core::context::Context::background().with_cancel();
        cancel.call();
        let cancelled = |method: &str, params: &str| {
            tsrs_api::session::with_request_context(&ctx, || call_err(&s, method, params))
        };
        let e = cancelled("emit", &format!("{{{sp}}}"));
        assert!(e.contains("context canceled"), "{e}");
        assert!(!std::path::Path::new(&dir.path("out/a.js")).exists());
        let e = cancelled("emitToString", &format!("{{{sp}}}"));
        assert!(e.contains("context canceled"), "{e}");
        let e = cancelled("transpileModule", r#"{"input":"export const b = 2;"}"#);
        assert!(e.contains("context canceled"), "{e}");
        // The same requests outside a cancelled request context still emit.
        call(&s, "emit", &format!("{{{sp}}}"));
        assert!(std::path::Path::new(&dir.path("out/a.js")).exists());
    });
}

/// Inferred project rebuilt while opening several `node_modules` files (a program is replaced, and its shared
/// data freed, inside one snapshot build). Freeing the project-reference mapper there was a use-after-free;
/// repeat to make the race likely to show.
#[test]
fn inferred_project_rebuild_frees_safely() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("inferred");
        dir.write("tsconfig.json", r#"{ "compilerOptions": { "strict": true } }"#);
        dir.write("src/index.ts", "export const x = 1;");
        dir.write(
            "node_modules/my-lib/package.json",
            r#"{"name":"my-lib","types":"./index.d.ts"}"#,
        );
        let a = dir.write("node_modules/my-lib/index.d.ts", "export declare const foo: string;");
        dir.write(
            "node_modules/other-lib/package.json",
            r#"{"name":"other-lib","types":"./index.d.ts"}"#,
        );
        let b = dir.write("node_modules/other-lib/index.d.ts", "export declare const bar: number;");
        let s = server(db, &dir.dir(), true);
        for _ in 0..25 {
            let r = call(
                &s,
                "createSnapshot",
                &format!("{{\"openFiles\":[{},{}]}}", quote(&a), quote(&b)),
            );
            let snap = match get(&r, "snapshot") {
                Value::Number(n) => *n as u64,
                _ => unreachable!(),
            };
            let dp = call(
                &s,
                "getDefaultProjectForFile",
                &format!("{{\"snapshot\":{snap},\"file\":{}}}", quote(&b)),
            );
            assert!(matches!(dp, Value::Object(_)));
            call(&s, "release", &format!("{{\"snapshot\":{snap}}}"));
        }
    });
}

#[test]
fn edits_can_retire_old_syntax_without_changing_file_identity() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("editlease");
        let cfg = dir.write(
            "tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"module":"nodenext","types":["addon"]},"include":["*.ts"]}"#,
        );
        let b = dir.write("b.ts", "export interface Item { key: number }\n");
        let pkg = dir.write(
            "node_modules/lib-item/index.d.ts",
            "export interface Info { value: ItemTag; }\n",
        );
        dir.write(
            "node_modules/lib-item/package.json",
            r#"{"name":"lib-item","version":"2.3.5","types":"index.d.ts"}"#,
        );
        let addon = dir
            .write("node_modules/@types/addon/index.d.ts", "interface ItemTag { name: string; }\n");
        dir.write(
            "node_modules/@types/addon/package.json",
            r#"{"name":"@types/addon","version":"1.0.0","types":"index.d.ts"}"#,
        );
        let body =
            "import type { Info } from 'lib-item';\nexport const f = (i: Info) => i.value.name;\nexport const entries: Item[] = [\n".to_owned() + &"{key:1},\n".repeat(400) + "];\n";
        let a = dir.write("a.ts", &format!("import {{Item}} from './b';\n{body}"));
        let s = server(db, &dir.dir(), false);
        let first = call(&s, "createSnapshot", &format!(r#"{{"openProjects":[{}]}}"#, quote(&cfg)));
        let original = num_of(get(&first, "snapshot"));
        let project = num_of(get(&first, "projects.0.handle"));
        let file = |snapshot| {
            s.with_snapshot_data(snapshot, |data| {
                let program = data.get_program(tsrs_project::Handle(project)).unwrap();
                assert!(program.get_source_file(&pkg).is_some());
                assert!(program.get_source_file(&addon).is_some());
                let source = program.get_source_file(&b).unwrap();
                (source.key(), std::sync::Arc::clone(source.api_version()))
            })
            .unwrap()
        };
        let info = |snapshot: u64| {
            call(
                &s,
                "getSymbolAtPosition",
                &format!(
                    r#"{{"snapshot":{snapshot},"project":{project},"file":{},"position":18}}"#,
                    quote(&b)
                ),
            )
        };
        let symbol = info(original);
        let descriptor = json::marshal(get(&symbol, "reference.file")).unwrap();
        let request = format!(r#"{{"file":{descriptor}}}"#);
        let lease = call(&s, "retainSourceFile", &request);
        let data = call(&s, "getCachedSourceFile", &request);
        let (old, identity) = file(original);
        // Without a notification the second file must stay at its original version.
        std::fs::write(&b, "export const different = 42;\n").unwrap();
        let release = |snapshot: u64| {
            call(&s, "release", &format!(r#"{{"snapshot":{snapshot}}}"#));
        };
        let mut current = original;
        for i in 1..=60 {
            std::fs::write(&a, format!("import {{Item}} from './b';\n{body}// edit {i}\n"))
                .unwrap();
            let response = call(
                &s,
                "updateSnapshot",
                &format!(
                    r#"{{"snapshot":{current},"changes":{{"ensurePrograms":true,"prepareAutoImports":{},"fileNotifications":{{"changed":[{}]}}}}}}"#,
                    quote(&a),
                    quote(&a)
                ),
            );
            if current != original {
                release(current);
            }
            current = num_of(get(&response, "snapshot"));
            if file(current).0 != old {
                break;
            }
        }
        // Both snapshots are still live. They share a wire identity, but
        // the second program no longer borrows syntax from the first.
        let (new, version) = file(current);
        assert_ne!(new, old);
        assert!(std::sync::Arc::ptr_eq(&version, &identity));
        s.with_snapshot_data(current, |data| {
            let project = data.get_project(tsrs_project::Handle(project)).unwrap();
            let registry = data.snapshot.auto_import_registry().unwrap();
            assert!(registry.is_prepared_for_importing_file(
                &a,
                &tsrs_ls::autoimport::ProjectID(project.id().0),
                data.snapshot.user_preferences(),
            ));
        })
        .unwrap();
        assert_eq!(info(current), symbol);
        assert_eq!(info(original), symbol);

        // A later notification must read from the real filesystem again.
        let response = call(
            &s,
            "updateSnapshot",
            &format!(
                r#"{{"snapshot":{current},"changes":{{"ensurePrograms":true,"fileNotifications":{{"changed":[{}]}}}}}}"#,
                quote(&b)
            ),
        );
        let next = num_of(get(&response, "snapshot"));
        assert!(!std::sync::Arc::ptr_eq(&file(next).1, &identity));
        assert_eq!(info(current), symbol);
        release(next);
        release(original);
        release(current);
        assert_eq!(call(&s, "getCachedSourceFile", &request), data);
        assert_eq!(
            call(&s, "releaseSourceFile", &json::marshal(&lease).unwrap()),
            Value::Bool(true)
        );
    });
}

#[test]
fn edits_of_a_configured_project_can_move_an_open_file() {
    check_open_file_edits(false, true);
    check_open_file_edits(false, false);
}

#[test]
fn project_references_keep_the_live_graph_for_an_open_file() {
    check_open_file_edits(true, true);
}

fn check_open_file_edits(references: bool, explicit_project: bool) {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("openfileedits");
        let cfg =
            dir.write("tsconfig.json", if references {
                dir.write("dep/tsconfig.json", r#"{"compilerOptions":{"noLib":true,"composite":true},"files":["dep.ts"]}"#);
                dir.write("dep/dep.ts", "export const n = 1;");
                r#"{"compilerOptions":{"noLib":true},"include":["*.ts"],"references":[{"path":"./dep"}]}"#
            } else {
                r#"{"compilerOptions":{"noLib":true},"include":["*.ts"]}"#
            });
        let b = dir.write("b.ts", "export const key = 1;\n");
        let body = "export const entries = [\n".to_owned() + &"{key:1},\n".repeat(600) + "];\n";
        let a = dir.write("a.ts", &body);
        let s = server(db, &dir.dir(), false);
        let first = call(
            &s,
            "createSnapshot",
            &if explicit_project {
                format!(r#"{{"openProjects":[{}],"openFiles":[{}]}}"#, quote(&cfg), quote(&b))
            } else {
                format!(r#"{{"openFiles":[{}]}}"#, quote(&b))
            },
        );
        let project = num_of(get(&first, "projects.0.handle"));
        let file_key = |snapshot| {
            s.with_snapshot_data(snapshot, |data| {
                let program = data.get_program(tsrs_project::Handle(project)).unwrap();
                program.get_source_file(&b).unwrap().key()
            })
            .unwrap()
        };
        let mut current = num_of(get(&first, "snapshot"));
        let key = file_key(current);
        let release = |snapshot: u64| {
            call(&s, "release", &format!(r#"{{"snapshot":{snapshot}}}"#));
        };
        let mut moved = false;
        // Cross the same eviction threshold as the configured-project case.
        for i in 1..=24 {
            std::fs::write(&a, format!("{body}// edit {i}\n")).unwrap();
            let response = call(
                &s,
                "updateSnapshot",
                &format!(
                    r#"{{"snapshot":{current},"changes":{{"ensurePrograms":true,"fileNotifications":{{"changed":[{}]}}}}}}"#,
                    quote(&a)
                ),
            );
            release(current);
            current = num_of(get(&response, "snapshot"));
            if file_key(current) != key {
                moved = true;
                break;
            }
        }
        assert_eq!(moved, !references);
        release(current);
    });
}

#[test]
fn an_edit_can_discover_a_file_outside_the_cached_program() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("editimport");
        let cfg = dir.write(
            "tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"types":[]},"files":["a.ts","b.ts"]}"#,
        );
        dir.write("b.ts", "export const key = 1;\n");
        let c = dir.write("c.ts", "export const key = 'other';\n");
        let body = "export const entries = [\n".to_owned() + &"{key:1},\n".repeat(420) + "];\n";
        let contents = |name: &str, i| {
            format!(
                "import {{key}} from './{name}';\nexport const result: number = key;\n{body}// edit {i}\n"
            )
        };
        let a = dir.write("a.ts", &contents("b", 0));
        let s = server(db, &dir.dir(), false);
        let first = call(&s, "createSnapshot", &format!(r#"{{"openProjects":[{}]}}"#, quote(&cfg)));
        let project = num_of(get(&first, "projects.0.handle"));
        let original = num_of(get(&first, "snapshot"));
        let check = |snapshot, imported: bool| {
            s.with_snapshot_data(snapshot, |data| {
                let p = data.get_program(tsrs_project::Handle(project)).unwrap();
                assert_eq!(p.get_source_file(&c).is_some(), imported);
            })
            .unwrap();
            let diagnostics = call(
                &s,
                "getSemanticDiagnostics",
                &format!(r#"{{"snapshot":{snapshot},"project":{project}}}"#),
            );
            assert_eq!(arr(&diagnostics).len(), usize::from(imported));
            if imported {
                assert_eq!(num_of(get(&diagnostics, "0.code")), 2322);
            }
        };
        let release = |snapshot: u64| {
            call(&s, "release", &format!(r#"{{"snapshot":{snapshot}}}"#));
        };
        check(original, false);
        let mut current = original;
        // Repeatedly cross the eviction threshold. Adding c requires a disk
        // lookup, and removing it changes the set of resolved modules.
        for i in 1..=32 {
            let imported = i % 2 == 1;
            std::fs::write(&a, contents(if imported { "c" } else { "b" }, i)).unwrap();
            let response = call(
                &s,
                "updateSnapshot",
                &format!(
                    r#"{{"snapshot":{current},"changes":{{"ensurePrograms":true,"fileNotifications":{{"changed":[{}]}}}}}}"#,
                    quote(&a)
                ),
            );
            let next = num_of(get(&response, "snapshot"));
            assert_eq!(next, current + 1);
            check(next, imported);
            if current != original {
                release(current);
            }
            current = next;
        }
        check(original, false);
        release(original);
        release(current);
    });
}
