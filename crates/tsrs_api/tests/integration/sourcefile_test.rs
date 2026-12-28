use crate::common::*;
use tsrs_api::{Handler, Response};
use tsrs_core::json::{self, Value};

fn program(s: &tsrs_api::Session<'_>, root: &str) -> (u64, u64) {
    let r = call(
        s,
        "createSnapshot",
        &format!(
            "{{\"createPrograms\":[{{\"rootFiles\":[{}],\"compilerOptions\":{{\"strict\":true}}}}]}}",
            quote(root)
        ),
    );
    let snap = match get(&r, "snapshot") {
        Value::Number(n) => *n as u64,
        _ => unreachable!(),
    };
    (snap, project_handle(s, snap, str_of(get(&r, "operation.createdPrograms.0"))))
}

#[test]
fn get_source_file_binary_and_json_and_checker_handles() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("sf");
        let a = dir.write(
            "a.ts",
            "export const greeting: string = 'hi';\nexport function f(x: number) { return x; }\n",
        );
        // Binary (msgpack mode) response.
        let s = server(db, &dir.dir(), true);
        let (snap, project) = program(&s, &a);
        let sp = format!("\"snapshot\":{snap},\"project\":{project}");
        let bin = match s
            .handle_request("getSourceFile", format!("{{{sp},\"file\":{}}}", quote(&a)).as_bytes())
            .unwrap()
        {
            Response::Binary(b) => b,
            r @ Response::Json(_) => panic!("{r:?}"),
        };
        assert!(bin.len() > 100);
        let decoded = tsrs_api_codec::decode_source_file(db, &bin).expect("decodes");
        let _ = decoded;
        // Missing file: empty RawBinary.
        assert_eq!(
            s.handle_request("getSourceFile", format!("{{{sp},\"file\":\"/nope.ts\"}}").as_bytes())
                .unwrap(),
            Response::Binary(Vec::new())
        );

        // Checker queries now produce node handles that resolve.
        let pos = "export const ".len();
        let sym = call(
            &s,
            "getSymbolAtPosition",
            &format!("{{{sp},\"file\":{},\"position\":{pos}}}", quote(&a)),
        );
        assert_eq!(str_of(get(&sym, "name")), "greeting", "{}", json::marshal(&sym).unwrap());
        let ty = call(
            &s,
            "getTypeAtPosition",
            &format!("{{{sp},\"file\":{},\"position\":{pos}}}", quote(&a)),
        );
        assert!(matches!(get(&ty, "id"), Value::Number(_)), "{}", json::marshal(&ty).unwrap());

        // JSON mode: { data: base64 }.
        let s2 = server(db, &dir.dir(), false);
        let (snap2, project2) = program(&s2, &a);
        let r = call(
            &s2,
            "getSourceFile",
            &format!("{{\"snapshot\":{snap2},\"project\":{},\"file\":{}}}", project2, quote(&a)),
        );
        assert!(str_of(get(&r, "data")).len() > 100);
        assert_eq!(
            call(
                &s2,
                "getSourceFile",
                &format!("{{\"snapshot\":{snap2},\"project\":{project2},\"file\":\"/nope.ts\"}}")
            ),
            Value::Null
        );
    });
}

#[test]
fn create_source_file_leases() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("csf");
        let s = server(db, &dir.dir(), false);
        let r = call(
            &s,
            "createSourceFile",
            r#"{"fileName":"/component.tsx","sourceText":"export const e = <div />;","options":{}}"#,
        );
        assert!(str_of(get(&r, "data")).len() > 50);
        for method in ["createSourceFile", "createSourceFileFromFile"] {
            let error = call_err(&s, method, r#"{"fileName":""}"#);
            assert!(error.contains("fileName must not be empty"), "{method}: {error}");
        }
        let e = call_err(
            &s,
            "createSourceFile",
            r#"{"fileName":"/x.ts","sourceText":"","options":{"scriptKind":5}}"#,
        );
        assert!(e.contains("invalid scriptKind 5"), "{e}");
        let e = call_err(&s, "releaseSourceFile", r#"{"lease":999}"#);
        assert!(e.contains("source file lease 999 not found"), "{e}");
        assert_eq!(call(&s, "releaseSourceFile", r#"{"lease":1}"#), Value::Bool(true));
        let e = call_err(
            &s,
            "retainSourceFile",
            r#"{"file":{"fileName":"/a.ts","path":"/a.ts","contentHash":"00","parseOptionsKey":"0","scriptKind":3,"nodeId":"1"}}"#,
        );
        assert!(e.contains("invalid source file descriptor"), "{e}");
    });
}

#[test]
fn get_symbol_of_declaration_uses_cached_file_node_index() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("declsym");
        let file = dir.write("symbols.ts", "function present() {}\nimport {} from './missing';\n");
        let s = session(db, &dir.dir(), false);
        let (snapshot, project) = program(&s, &file);
        let symbol = call(
            &s,
            "getSymbolAtPosition",
            &format!(
                "{{\"snapshot\":{snapshot},\"project\":{},\"file\":{},\"position\":9}}",
                project,
                quote(&file),
            ),
        );
        let descriptor = json::marshal(get(&symbol, "reference.file")).unwrap();
        let index = str_of(get(&symbol, "declarations.0"))
            .split('.')
            .next()
            .unwrap()
            .parse::<u32>()
            .unwrap();
        let lookup = |index: u32| format!("{{\"file\":{descriptor},\"index\":{index}}}");
        let from_declaration = call(&s, "getSymbolOfDeclaration", &lookup(index));
        assert_eq!(get(&from_declaration, "name"), get(&symbol, "name"));
        assert_eq!(get(&from_declaration, "reference"), get(&symbol, "reference"));

        // A node without a binder symbol (the function body) answers null instead of an error.
        let sd = s.snapshot_data(snapshot).unwrap();
        let source = sd.get_program(tsrs_project::Handle(project)).unwrap().get_source_file(&file);
        let body = source.unwrap().statements().nodes()[0].body().unwrap();
        let body_index = tsrs_api_codec::build_node_index_table(source.unwrap().get())
            .get_index(tsrs_ast::get_node_id(body));
        assert_eq!(call(&s, "getSymbolOfDeclaration", &lookup(body_index)), Value::Null);

        let zero = call_err(&s, "getSymbolOfDeclaration", &lookup(0));
        assert!(zero.contains("declaration node index 0 is out of range"), "{zero}");
        let outside = call_err(&s, "getSymbolOfDeclaration", &lookup(u32::MAX));
        assert!(outside.contains("is out of range"), "{outside}");
        let malformed = call_err(
            &s,
            "getSymbolOfDeclaration",
            &format!("{{\"file\":{descriptor},\"index\":4294967296}}"),
        );
        assert!(malformed.contains("api: invalid request"), "{malformed}");
    });
}

#[test]
fn cached_symbol_queries_preserve_declaration_order_and_owner() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("cachedmembers");
        let file = dir
            .write("members.ts", "interface Pair { zebra: number; alpha: string }\nexport {};\n");
        let s = server(db, &dir.dir(), false);
        let (snapshot, project) = program(&s, &file);
        let pair = call(
            &s,
            "getSymbolAtPosition",
            &format!(
                r#"{{"snapshot":{snapshot},"project":{project},"file":{},"position":10}}"#,
                quote(&file),
            ),
        );
        let query = |symbol: &Value| {
            format!(r#"{{"symbol":{}}}"#, json::marshal(get(symbol, "reference")).unwrap())
        };
        let descriptor = json::marshal(get(&pair, "reference.file")).unwrap();
        let request = format!(r#"{{"file":{descriptor}}}"#);
        let lease = call(&s, "retainSourceFile", &request);
        let data = call(&s, "getCachedSourceFile", &request);
        let members = call(&s, "getMembersOfSymbol", &query(&pair));
        assert_eq!(str_of(get(&members, "0.name")), "zebra");
        assert_eq!(str_of(get(&members, "1.name")), "alpha");
        for member in ["0", "1"] {
            let symbol = get(&members, member);
            let parent = call(&s, "getParentOfSymbol", &query(symbol));
            assert_eq!(parent, pair);
            let handle = str_of(get(symbol, "declarations.0"));
            let index = handle.split('.').next().unwrap();
            let lookup = format!(r#"{{"file":{descriptor},"index":{index}}}"#);
            assert_eq!(call(&s, "getSymbolOfDeclaration", &lookup), *symbol);
        }
        assert_eq!(
            call(&s, "releaseSourceFile", &json::marshal(&lease).unwrap()),
            Value::Bool(true)
        );
        assert_eq!(call(&s, "getCachedSourceFile", &request), data);
    });
}

#[test]
fn get_config_source_file_root_and_extended_repeatedly() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("cfgsf");
        let base = dir.write("base.json", r#"{ "compilerOptions": { "strict": true } }"#);
        let cfg =
            dir.write("tsconfig.json", r#"{ "extends": "./base.json", "include": ["*.ts"] }"#);
        dir.write("a.ts", "export {};\n");
        let s = server(db, &dir.dir(), true);
        let r = call(&s, "createSnapshot", &format!("{{\"openProjects\":[{}]}}", quote(&cfg)));
        let snap = match get(&r, "snapshot") {
            Value::Number(n) => *n as u64,
            _ => unreachable!(),
        };
        let project = num_of(get(&r, "projects.0.handle"));
        let req = |f: &str| {
            format!("{{\"snapshot\":{snap},\"project\":{},\"file\":{}}}", project, quote(f))
        };
        let get_bin =
            |f: &str| match s.handle_request("getConfigSourceFile", req(f).as_bytes()).unwrap() {
                Response::Binary(b) => b,
                r @ Response::Json(_) => panic!("{r:?}"),
            };
        let root = get_bin(&cfg);
        assert_ne!(root, [] as [u8; 0]);
        let first = get_bin(&base);
        assert_ne!(first, [] as [u8; 0]);
        for _ in 0..50 {
            let again = get_bin(&base);
            // Same content each time (the source file id header word differs per fresh parse, like Go).
            assert_eq!(again.len(), first.len());
            tsrs_api_codec::decode_source_file(db, &again).expect("decodes");
        }
        assert_eq!(get_bin(&dir.path("other.json")), [] as [u8; 0]);
    });
}

// Go session.go handleTypeToTypeNode (since 0b0aeb31e): a type the node builder cannot name has no type node, which
// binary responses send as an empty RawBinary (the sync client's `undefined`) instead of `null`; JSON responses and
// batches still send `null`.
#[test]
fn type_to_type_node_without_a_node() {
    tsrs_compiler::with_session(|db| {
        const TEXT: &str = "export const x = new (class { a = 1; })();\nexport const y = 1;\n";
        let dir = TempDir::new("ttn");
        let main = dir.write("main.ts", TEXT);
        for binary in [true, false] {
            let s = session(db, &dir.dir(), binary);
            let (snap, project) = program(&s, &main);
            let sp = format!("\"snapshot\":{snap},\"project\":{project}");
            let file = s
                .snapshot_data(snap)
                .unwrap()
                .get_program(tsrs_project::Handle(project))
                .unwrap()
                .get_source_file(&main)
                .unwrap();
            let location = quote(&format!("1.#{}", tsrs_ast::get_node_id(file.as_node()).0));
            let type_to_type_node = |name: &str| {
                let position = TEXT.find(&format!("{name} =")).unwrap();
                let ty = call(
                    &s,
                    "getTypeAtPosition",
                    &format!("{{{sp},\"file\":{},\"position\":{position}}}", quote(&main)),
                );
                format!("{{{sp},\"type\":{},\"location\":{location}}}", num_of(get(&ty, "id")))
            };

            let params = type_to_type_node("x");
            let response = s.handle_request("typeToTypeNode", params.as_bytes()).unwrap();
            if binary {
                assert_eq!(response, Response::Binary(Vec::new()));
            } else {
                assert_eq!(response, Response::Json("null".to_string()));
            }
            let batch = call(
                &s,
                "batchRequests",
                &format!(
                    "{{\"requests\":[{{\"method\":\"typeToTypeNode\",\"params\":{params}}}]}}"
                ),
            );
            assert_eq!(get(&batch, "responses.0.result"), &Value::Null);

            // A nameable type still has a node.
            match s.handle_request("typeToTypeNode", type_to_type_node("y").as_bytes()).unwrap() {
                Response::Binary(data) => assert!(binary && !data.is_empty()),
                Response::Json(text) => {
                    assert!(!binary && text.starts_with("{\"data\":"), "{text}");
                }
            }
        }
    });
}
