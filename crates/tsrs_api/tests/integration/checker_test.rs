// Real-program tests for the checker lane: a real tsrs_project snapshot (configured tsconfig project
// over an in-memory FS with the bundled libs) and the real API checker; no mocks of checker behavior.
//
// `TestHost` stands in for the parts core/codec own (node index tables, source-file descriptors, AST
// encoding). Its node index follows Go `encoder.BuildNodeIndexTable` ordering for nodes (pre-order,
// JSDoc after children) but does not reserve NodeList slots, so its handles are only meaningful inside
// these tests; the real handles come from tsrs_api_codec.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use tsrs_api::checker::host::CachedFileScope;
use tsrs_api::checker::host::CheckerError;
use tsrs_api::checker::host::CheckerErrorKind;
use tsrs_api::checker::host::CheckerHost;
use tsrs_api::checker::host::CheckerResponse;
use tsrs_api::checker::host::CheckerResult;
use tsrs_api::checker::host::SnapshotScope;
use tsrs_api::sourcefiles::ResolvedNode;
use tsrs_ast::NodeHandle as _;

use tsrs_ast::{Node, SourceFile};
use tsrs_checker::TypeFlags;
use tsrs_compiler::Program;
use tsrs_core::P;
use tsrs_core::collections::Set;
use tsrs_core::context::{CheckerLifetime, Context, with_checker_lifetime};
use tsrs_core::json::{self, JsonMap, Value};
use tsrs_core::tspath::Path;
use tsrs_project::{
    APISnapshotRequest, FileChangeSummary, SessionInit, SessionOptions, Snapshot, SnapshotHost,
};
use tsrs_vfs::{FS, bundled, vfstest};

use crate::checker::coverage_table::PINNED_METHODS;
use crate::checker::coverage_types::{Lane, Status};
use tsrs_api::checker::dispatch::{handle, is_checker_method};
use tsrs_api::checker::registry::CheckerRegistry;

const MAIN: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/checker/testdata/go_probe/fixture/main.ts"
));

const TYPES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/checker/testdata/go_probe/fixture/types.d.ts"
));

const TSCONFIG: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/checker/testdata/go_probe/fixture/tsconfig.json"
));

const OTHER: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/checker/testdata/go_probe/fixture/other.ts"
));

struct TestHost<'db> {
    snapshot_host: Arc<SnapshotHost<'db>>,
    snapshot: Arc<Snapshot<'db>>,
    registry: Arc<CheckerRegistry<'db>>,
    handle: u64,
    project: tsrs_project::Handle,
    file_releases: Rc<Cell<usize>>,
    /// Auto-import snapshots handed to handlers (to check they were released).
    clones: std::sync::Mutex<Vec<Arc<Snapshot<'db>>>>,
}

impl Drop for TestHost<'_> {
    fn drop(&mut self) {
        self.registry.release();
        self.snapshot.deref();
    }
}

fn node_table<'db>(file: P<'db, SourceFile<'db>>) -> Vec<P<'db, Node<'db>>> {
    fn visit<'db>(
        node: P<'db, Node<'db>>,
        file: P<'db, SourceFile<'db>>,
        out: &mut Vec<P<'db, Node<'db>>>,
    ) {
        out.push(node);
        node.for_each_child(&mut |child: P<Node>| {
            visit(child, file, out);
            false
        });
        for jsdoc in node.jsdoc(Some(file.get())) {
            visit(*jsdoc, file, out);
        }
    }
    let mut out = Vec::new();
    visit(file.as_node(), file, &mut out);
    out
}

impl<'db> TestHost<'db> {
    fn new(db: tsrs_compiler::ProgramDb<'db>, files: &[(&str, &str)]) -> TestHost<'db> {
        TestHost::with_configs(db, files, &["/p/tsconfig.json"])
    }

    /// Opens every config; `project` is the first one.
    fn with_configs(
        db: tsrs_compiler::ProgramDb<'db>,
        files: &[(&str, &str)],
        configs: &[&str],
    ) -> TestHost<'db> {
        let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(vfstest::from_map(
            files.iter().map(|(k, v)| (k.to_string(), v.to_string())),
            true,
        )));
        let init = SessionInit {
            background_ctx: Context::background(),
            options: Arc::new(SessionOptions {
                current_directory: "/".to_string(),
                default_library_path: bundled::lib_path(),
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
        };
        let snapshot_host = tsrs_project::new_snapshot_host(db, &init);
        let root = snapshot_host.new_root_snapshot();
        let mut open = Set::default();
        let mut ensure = Set::default();
        let ids: Vec<tsrs_project::ID> = configs
            .iter()
            .map(|c| {
                tsrs_project::parse_configured_project_id(&Path::new(c.to_string()))
                    .unwrap()
                    .as_id()
            })
            .collect();
        for (config, id) in configs.iter().zip(&ids) {
            open.add(config.to_string());
            ensure.add(id.clone());
        }
        let id = ids[0].clone();
        let request = APISnapshotRequest {
            open_projects: Some(open),
            ensure_programs: Some(ensure),
            ..Default::default()
        };
        let snapshot = match snapshot_host.clone_snapshot(
            db,
            &Context::background(),
            &root,
            FileChangeSummary::default(),
            Some(Arc::new(request)),
        ) {
            Ok(s) => s,
            Err((_, e)) => panic!("snapshot failed: {e:?}"),
        };
        root.deref();
        let handle = snapshot.id();
        let project = snapshot.project_collection.get_project(&id).unwrap().handle();
        TestHost {
            snapshot_host,
            snapshot,
            registry: Arc::new(CheckerRegistry::default()),
            handle,
            project,
            file_releases: Rc::default(),
            clones: std::sync::Mutex::default(),
        }
    }

    fn program(&self) -> std::sync::Arc<Program<'db>> {
        self.snapshot
            .project_collection
            .get_project_by_handle(self.project)
            .unwrap()
            .get_program()
            .unwrap()
    }

    fn call(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        method: &str,
        params: &str,
    ) -> CheckerResult<Value> {
        let params =
            json::unmarshal(params).unwrap_or_else(|e| panic!("bad test params {e}: {params}"));
        match handle(db, self, method, &params).expect("checker method")? {
            CheckerResponse::Json(v) => Ok(v),
            CheckerResponse::EncodedNode(Some(bytes)) => {
                Ok(Value::String(String::from_utf8(bytes).unwrap()))
            }
            CheckerResponse::EncodedNode(None) => Ok(Value::Null),
        }
    }

    fn ok(&self, db: tsrs_compiler::ProgramDb<'db>, method: &str, params: &str) -> Value {
        self.call(db, method, params).unwrap_or_else(|e| panic!("{method}({params}) failed: {e}"))
    }

    /// `{"snapshot":H,"project":P,<extra>}`
    fn sp(&self, extra: &str) -> String {
        let sep = if extra.is_empty() { "" } else { "," };
        format!(r#"{{"snapshot":{},"project":{}{sep}{extra}}}"#, self.handle, self.project.0)
    }

    fn type_at(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        file: &str,
        text: &str,
        needle: &str,
    ) -> Value {
        self.ok(
            db,
            "getTypeAtPosition",
            &self.sp(&format!(r#""file":"{file}","position":{}"#, utf16_pos(text, needle))),
        )
    }

    fn symbol_at(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        file: &str,
        text: &str,
        needle: &str,
    ) -> Value {
        self.ok(
            db,
            "getSymbolAtPosition",
            &self.sp(&format!(r#""file":"{file}","position":{}"#, utf16_pos(text, needle))),
        )
    }

    fn type_string(&self, db: tsrs_compiler::ProgramDb<'db>, t: &Value) -> String {
        str_of(&self.ok(db, "typeToString", &self.sp(&format!(r#""type":{}"#, num(t, "id")))))
    }

    fn symbol_ref(symbol: &Value) -> String {
        json::marshal(field(symbol, "reference")).unwrap()
    }

    fn handle_at(&self, file: &str, text: &str, needle: &str) -> String {
        let sf = self.program().get_source_file(file).unwrap();
        let utf8 = u32::try_from(text.find(needle).unwrap())
            .expect("test source fits in a source position");
        let node = tsrs_astnav::get_touching_property_name(sf, utf8);
        self.node_handle(node).unwrap()
    }

    /// Count published types and symbols as well as reserved bytes. A new
    /// record can consume a slot already reserved by the previous request.
    fn api_checker_usage(&self) -> (usize, u32, u32) {
        let ctx = with_checker_lifetime(&self.context(), CheckerLifetime::API);
        let program = self.program();
        let checker = program.get_type_checker(&ctx);
        (checker.db.local_records().used_bytes(), checker.type_count, checker.symbol_count)
    }
}

impl<'db> CheckerHost<'db> for TestHost<'db> {
    fn context(&self) -> Context {
        Context::background()
    }

    fn snapshot(&self, handle: u64) -> CheckerResult<SnapshotScope<'db>> {
        if handle != self.handle || self.registry.is_released() {
            return Err(CheckerError::client(format!("snapshot {handle} not found")));
        }
        self.snapshot_host.retain_snapshot(&self.snapshot);
        let snapshot = std::sync::Arc::clone(&self.snapshot);
        let release_snapshot = std::sync::Arc::clone(&snapshot);
        Ok(SnapshotScope {
            handle,
            snapshot,
            registry: std::sync::Arc::clone(&self.registry),
            release: Some(Box::new(move || release_snapshot.deref())),
        })
    }

    fn acquire_cached_source_file(
        &self,
        descriptor: &Value,
    ) -> CheckerResult<CachedFileScope<'db>> {
        // Mirrors core's lease cache: once the last snapshot holding the file is released it is gone
        // (Go: "source file is not available").
        if self.registry.is_released() {
            return Err(CheckerError::client("source file is not available"));
        }
        let path = str_of(field(descriptor, "path"));
        let file = self
            .program()
            .get_source_file_by_path(&Path::new(path))
            .ok_or_else(|| CheckerError::client("source file not cached"))?;
        if self.source_file_descriptor(file)? != *descriptor {
            return Err(CheckerError::client("source file descriptor mismatch"));
        }
        let releases = Rc::clone(&self.file_releases);
        Ok(CachedFileScope::custom(
            file,
            Some(Box::new(move || {
                releases.set(releases.get() + 1);
            })),
        ))
    }

    fn source_file_descriptor(&self, file: P<'db, SourceFile<'db>>) -> CheckerResult<Value> {
        Ok(json::unmarshal(&format!(
            r#"{{"fileName":{},"path":{},"contentHash":"","parseOptionsKey":"","scriptKind":{},"nodeId":"{}"}}"#,
            json::marshal_string(file.file_name()),
            json::marshal_string(file.path()),
            file.script_kind.get() as i32,
            self.source_file_node_id(file)?
        ))
        .unwrap())
    }

    fn source_file_node_id(&self, file: P<'db, SourceFile<'db>>) -> CheckerResult<u64> {
        Ok(tsrs_ast::get_node_id(file.as_node()).0)
    }

    fn node_handle(&self, node: P<'db, Node<'db>>) -> CheckerResult<String> {
        let file = tsrs_ast::get_source_file_of_node(node)
            .ok_or_else(|| CheckerError::client("node has no source file"))?;
        let idx = node_table(file)
            .iter()
            .position(|n| *n == node)
            .ok_or_else(|| CheckerError::client("node not in table"))?;
        Ok(format!("{}.{}.{}", idx + 1, node.kind() as i16, file.path().as_str()))
    }

    fn resolve_node_handle<'program>(
        &self,
        program: &'program Program<'db>,
        handle: &str,
    ) -> CheckerResult<ResolvedNode<'db, 'program>> {
        let mut parts = handle.splitn(3, '.');
        let (Some(idx), Some(_kind), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(CheckerError::client(format!("invalid node handle {handle:?}")));
        };
        let idx: usize = idx
            .parse()
            .map_err(|_| CheckerError::client(format!("invalid node handle {handle:?}")))?;
        let file = program
            .get_source_file_by_path(&Path::new(path))
            .ok_or_else(|| CheckerError::client("stale node handle"))?;
        let node = node_table(file)
            .get(idx.wrapping_sub(1))
            .copied()
            .ok_or_else(|| CheckerError::client("stale node handle"))?;
        ResolvedNode::from_ids(
            program,
            tsrs_ast::get_node_id(file.as_node()),
            tsrs_ast::get_node_id(node),
        )
        .ok_or_else(|| CheckerError::client("stale node handle"))
    }

    fn clone_snapshot_with_auto_imports(
        &self,
        base: &Snapshot<'db>,
        file_name: &str,
    ) -> CheckerResult<Arc<Snapshot<'db>>> {
        let uri = tsrs_ls::lsconv::file_name_to_document_uri(file_name);
        let s = self.snapshot_host.clone_snapshot_with_auto_imports(
            self.snapshot_host.db,
            &Context::background(),
            base,
            &uri,
            None,
        );
        self.clones.lock().unwrap().push(std::sync::Arc::clone(&s));
        Ok(s)
    }

    fn try_adopt_snapshot_in_background(
        &self,
        _base: &std::sync::Arc<Snapshot<'db>>,
        _prepared: &std::sync::Arc<Snapshot<'db>>,
    ) {
    }

    fn encode_node(&self, node: P<'db, Node<'db>>) -> CheckerResult<Vec<u8>> {
        // Test stand-in for the codec: the node kind is enough to check the handler built a node.
        Ok(format!("{:?}", node.kind()).into_bytes())
    }
}

// --- JSON helpers ---

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    match v {
        Value::Object(o) => o.get(key).unwrap_or(&Value::Null),
        _ => panic!("not an object ({key}): {v:?}"),
    }
}

fn num(v: &Value, key: &str) -> u64 {
    match field(v, key) {
        Value::Number(n) => *n as u64,
        other => panic!("{key} not a number: {other:?} in {}", json::marshal(v).unwrap()),
    }
}

fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => panic!("not a string: {v:?}"),
    }
}

fn arr(v: &Value) -> &Vec<Value> {
    match v {
        Value::Array(a) => a,
        _ => panic!("not an array: {}", json::marshal(v).unwrap()),
    }
}

fn names(v: &Value) -> Vec<String> {
    arr(v).iter().map(|s| str_of(field(s, "name"))).collect()
}

/// UTF-16 offset of the first occurrence of `needle` (what the JS client sends).
fn utf16_pos(text: &str, needle: &str) -> usize {
    let byte = text.find(needle).unwrap_or_else(|| panic!("{needle:?} not in fixture"));
    text[..byte].encode_utf16().count()
}

fn fixture(db: tsrs_compiler::ProgramDb<'_>) -> TestHost<'_> {
    TestHost::new(
        db,
        &[
            ("/p/tsconfig.json", TSCONFIG),
            ("/p/main.ts", MAIN),
            ("/p/types.d.ts", TYPES),
            ("/p/other.ts", OTHER),
        ],
    )
}

const MAIN_FILE: &str = "/p/main.ts";

// --- Tests ---

#[test]
fn coverage_inventory_matches_pinned_proto_and_dispatch() {
    assert_eq!(PINNED_METHODS.len(), 212);
    let mut seen = rustc_hash::FxHashSet::default();
    for row in PINNED_METHODS {
        assert!(seen.insert(row.method), "duplicate {}", row.method);
        let dispatched = is_checker_method(row.method);
        match row.status {
            Status::Implemented | Status::Tested => {
                assert!(dispatched, "{} marked {:?} but not dispatched", row.method, row.status);
            }
            Status::Planned | Status::NotOwned => {
                assert!(!dispatched, "{} dispatched but marked {:?}", row.method, row.status);
            }
        }
        assert_eq!(
            row.lane == Lane::Checker,
            dispatched || row.status == Status::Planned,
            "{} lane/dispatch mismatch",
            row.method
        );
    }
    // Same set and order as core's methods.rs inventory.
    let core: Vec<&str> = tsrs_api::methods::METHODS.iter().map(|m| m.name).collect();
    let ours: Vec<&str> = PINNED_METHODS.iter().map(|r| r.method).collect();
    assert_eq!(core, ours);
    for m in &tsrs_api::methods::METHODS {
        if is_checker_method(m.name) {
            assert_eq!(
                m.owner,
                tsrs_api::methods::Owner::Checker,
                "{} dispatched by checker but owned by core",
                m.name
            );
        }
    }
    // Against the pinned Go source when ts-ref is checked out.
    let proto = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ts-ref/tsc/internal/api/proto.go");
    if let Ok(src) = std::fs::read_to_string(proto) {
        let pinned: Vec<String> = src
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                let rest = l.strip_prefix("Method")?;
                let (_, value) = rest.split_once("Method = \"")?;
                Some(value.trim_end_matches('"').to_string())
            })
            .collect();
        assert_eq!(pinned, ours);
    }
}

#[test]
fn types_and_symbols_at_utf16_positions() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        // `box` comes after a line with non-BMP / non-ASCII text: positions are UTF-16 offsets.
        let s = h.symbol_at(db, MAIN_FILE, MAIN, "box:");
        assert_eq!(str_of(field(&s, "name")), "box");
        let t = h.type_at(db, MAIN_FILE, MAIN, "box:");
        assert_eq!(h.type_string(db, &t), "Box<number>");
        // Unicode identifier.
        let s = h.symbol_at(db, MAIN_FILE, MAIN, "ünïcödé");
        assert_eq!(str_of(field(&s, "name")), "ünïcödé");
        let t = h.type_at(db, MAIN_FILE, MAIN, "ünïcödé");
        assert_eq!(h.type_string(db, &t), "\"é😀\"");
        assert_eq!(field(&t, "value"), &Value::String("é😀".to_string()));
        // Batch variants keep positions aligned, with null where nothing is found.
        let positions = format!(
            "[{},{},{}]",
            utf16_pos(MAIN, "box:"),
            utf16_pos(MAIN, "p:"),
            MAIN.encode_utf16().count() + 50
        );
        let syms = h.ok(
            db,
            "getSymbolsAtPositions",
            &h.sp(&format!(r#""file":"{MAIN_FILE}","positions":{positions}"#)),
        );
        let syms = arr(&syms);
        assert_eq!(syms.len(), 3);
        assert_eq!(str_of(field(&syms[0], "name")), "box");
        assert_eq!(str_of(field(&syms[1], "name")), "p");
        // Past EOF GetTouchingPropertyName yields the source file itself: its module symbol (as in Go).
        assert_eq!(str_of(field(&syms[2], "name")), "\"/p/main\"");
        let types = h.ok(
            db,
            "getTypesAtPositions",
            &h.sp(&format!(r#""file":"{MAIN_FILE}","positions":{positions}"#)),
        );
        assert_eq!(h.type_string(db, &arr(&types)[1]), "Pair<string, U>");
        // Snapshot-owned vs file-owned references.
        let s = h.symbol_at(db, MAIN_FILE, MAIN, "box:");
        assert_eq!(
            num(field(&s, "reference"), "kind"),
            0,
            "binder symbol of a source file is file-owned"
        );
        assert_ne!(arr(field(&s, "declarations")).as_slice(), []);
    });
}

#[test]
fn symbol_types_aliases_and_imports() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        // Imported alias from a .d.ts.
        let make_alias = h.symbol_at(db, MAIN_FILE, MAIN, "make }");
        let aliased = h.ok(
            db,
            "getAliasedSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&make_alias))),
        );
        assert_eq!(str_of(field(&aliased, "name")), "make");
        let flags = h.ok(
            db,
            "getSymbolFlags",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&make_alias))),
        );
        assert_eq!(
            flags,
            Value::Number((num(&make_alias, "flags") | num(&aliased, "flags")) as f64)
        );
        let decl = str_of(&arr(field(&aliased, "declarations"))[0]);
        assert!(decl.ends_with("/p/types.d.ts"), "{decl}");
        let immediate = h.ok(
            db,
            "getImmediateAliasedSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&make_alias))),
        );
        assert_eq!(str_of(field(&immediate, "name")), "make");
        let fq = h.ok(
            db,
            "getFullyQualifiedName",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&aliased))),
        );
        assert_eq!(str_of(&fq), "\"/p/types\".make");
        // Type alias: declared type is the union; types and alias symbol come back.
        let u = h.symbol_at(db, MAIN_FILE, MAIN, "U = ");
        let declared = h.ok(
            db,
            "getDeclaredTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&u))),
        );
        assert_eq!(h.type_string(db, &declared), "U");
        let members =
            h.ok(db, "getTypesOfType", &h.sp(&format!(r#""objectId":{}"#, num(&declared, "id"))));
        let mut member_strings: Vec<String> =
            arr(&members).iter().map(|t| h.type_string(db, t)).collect();
        member_strings.sort();
        assert_eq!(member_strings, ["number", "string"]);
        let alias_symbol = h.ok(
            db,
            "getAliasSymbolOfType",
            &h.sp(&format!(r#""objectId":{}"#, num(&declared, "id"))),
        );
        assert_eq!(str_of(field(&alias_symbol, "name")), "U");
        // Assignability between handles.
        let string_t = h.ok(db, "getStringType", &h.sp(""));
        let a = h.ok(
            db,
            "isTypeAssignableTo",
            &h.sp(&format!(
                r#""source":{},"target":{}"#,
                num(&string_t, "id"),
                num(&declared, "id")
            )),
        );
        let b = h.ok(
            db,
            "isTypeAssignableTo",
            &h.sp(&format!(
                r#""source":{},"target":{}"#,
                num(&declared, "id"),
                num(&string_t, "id")
            )),
        );
        assert_eq!((a, b), (Value::Bool(true), Value::Bool(false)));
        // getTypesOfSymbols batch.
        let box_sym = h.symbol_at(db, MAIN_FILE, MAIN, "box:");
        let types = h.ok(
            db,
            "getTypesOfSymbols",
            &h.sp(&format!(
                r#""symbols":[{},{}]"#,
                TestHost::symbol_ref(&box_sym),
                TestHost::symbol_ref(&u)
            )),
        );
        assert_eq!(h.type_string(db, &arr(&types)[0]), "Box<number>");
    });
}

#[test]
fn generics_properties_index_infos_and_type_arguments() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let t = h.type_at(db, MAIN_FILE, MAIN, "box:");
        let id = num(&t, "id");
        let args = h.ok(db, "getTypeArguments", &h.sp(&format!(r#""type":{id}"#)));
        assert_eq!(arr(&args).iter().map(|a| h.type_string(db, a)).collect::<Vec<_>>(), ["number"]);
        let target = h.ok(db, "getTargetOfType", &h.sp(&format!(r#""objectId":{id}"#)));
        assert_eq!(num(&target, "id"), num(&t, "target"));
        let tps = h.ok(
            db,
            "getTypeParametersOfType",
            &h.sp(&format!(r#""objectId":{}"#, num(&target, "id"))),
        );
        assert_eq!(arr(&tps).iter().map(|a| h.type_string(db, a)).collect::<Vec<_>>(), ["T"]);
        let props = h.ok(db, "getPropertiesOfType", &h.sp(&format!(r#""type":{id}"#)));
        assert_eq!(names(&props), ["value"]);
        let prop = h.ok(db, "getPropertyOfType", &h.sp(&format!(r#""type":{id},"name":"value""#)));
        let prop_type = h.ok(
            db,
            "getTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&prop))),
        );
        assert_eq!(h.type_string(db, &prop_type), "number");
        let missing =
            h.ok(db, "getPropertyOfType", &h.sp(&format!(r#""type":{id},"name":"nope""#)));
        assert_eq!(missing, Value::Null);
        let infos = h.ok(db, "getIndexInfosOfType", &h.sp(&format!(r#""type":{id}"#)));
        assert_eq!(arr(&infos).len(), 1);
        assert_eq!(h.type_string(db, field(&arr(&infos)[0], "keyType")), "string");
        let info = h.ok(db, "getIndexInfoOfType", &h.sp(&format!(r#""type":{id},"kind":0"#)));
        assert_eq!(h.type_string(db, field(&info, "valueType")), "unknown");
        let bad = h
            .call(db, "getIndexInfoOfType", &h.sp(&format!(r#""type":{id},"kind":7"#)))
            .unwrap_err();
        assert_eq!(bad.kind, CheckerErrorKind::Client);
        // Generic arrow: call signature type parameters.
        let f = h.type_at(db, MAIN_FILE, MAIN, "fn =");
        let sigs = h.ok(
            db,
            "getSignaturesOfType",
            &h.sp(&format!(r#""type":{},"kind":0"#, num(&f, "id"))),
        );
        let sig = &arr(&sigs)[0];
        assert_eq!(arr(field(sig, "typeParameters")).len(), 1);
        let tps = h.ok(
            db,
            "getTypeParametersOfSignature",
            &h.sp(&format!(r#""objectId":{}"#, num(sig, "id"))),
        );
        assert_eq!(h.type_string(db, &arr(&tps)[0]), "T");
    });
}

#[test]
fn overloads_signatures_and_resolution() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let over = h.symbol_at(db, MAIN_FILE, MAIN, "over(x: string)");
        let t = h.ok(
            db,
            "getTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&over))),
        );
        let sigs = h.ok(
            db,
            "getSignaturesOfType",
            &h.sp(&format!(r#""type":{},"kind":0"#, num(&t, "id"))),
        );
        let sigs = arr(&sigs);
        assert_eq!(sigs.len(), 2);
        let returns: Vec<String> = sigs
            .iter()
            .map(|s| {
                h.type_string(
                    db,
                    &h.ok(
                        db,
                        "getReturnTypeOfSignature",
                        &h.sp(&format!(r#""objectId":{}"#, num(s, "id"))),
                    ),
                )
            })
            .collect();
        assert_eq!(returns, ["string", "number"]);
        let params = h.ok(
            db,
            "getParametersOfSignature",
            &h.sp(&format!(r#""objectId":{}"#, num(&sigs[1], "id"))),
        );
        assert_eq!(names(&params), ["x"]);
        let p0 = h.ok(
            db,
            "getParameterType",
            &h.sp(&format!(r#""signature":{},"index":0"#, num(&sigs[1], "id"))),
        );
        assert_eq!(h.type_string(db, &p0), "number");
        let neg = h
            .call(
                db,
                "getParameterType",
                &h.sp(&format!(r#""signature":{},"index":-1"#, num(&sigs[1], "id"))),
            )
            .unwrap_err();
        assert_eq!(neg.kind, CheckerErrorKind::Client);
        let construct = h.ok(
            db,
            "getSignaturesOfType",
            &h.sp(&format!(r#""type":{},"kind":1"#, num(&t, "id"))),
        );
        assert_eq!(arr(&construct).as_slice(), []);
        // Overload resolution at the call site `over(42)`.
        let call = {
            let sf = h.program().get_source_file(MAIN_FILE).unwrap();
            let pos = u32::try_from(MAIN.find("over(42)").unwrap())
                .expect("test source fits in a source position");
            let ident = tsrs_astnav::get_touching_property_name(sf, pos);
            h.node_handle(ident.parent().unwrap()).unwrap()
        };
        let resolved = h.ok(db, "getResolvedSignature", &h.sp(&format!(r#""location":"{call}""#)));
        let ret = h.ok(
            db,
            "getReturnTypeOfSignature",
            &h.sp(&format!(r#""objectId":{}"#, num(&resolved, "id"))),
        );
        assert_eq!(h.type_string(db, &ret), "number");
        assert_eq!(h.type_string(db, &h.type_at(db, MAIN_FILE, MAIN, "r =")), "number");
        // Signature display.
        let decl = h.ok(
            db,
            "signatureToSignatureDeclaration",
            &h.sp(&format!(
                r#""signature":{},"kind":{}"#,
                num(&sigs[0], "id"),
                tsrs_ast::Kind::FunctionDeclaration as i32
            )),
        );
        assert_eq!(str_of(&decl), "FunctionDeclaration");
        let node = h.ok(db, "typeToTypeNode", &h.sp(&format!(r#""type":{}"#, num(&t, "id"))));
        // Two overloads print as a type literal with two call signatures.
        assert_eq!(str_of(&node), "TypeLiteral");
    });
}

#[test]
fn classes_predicates_enums_and_jsdoc() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let dog = h.symbol_at(db, MAIN_FILE, MAIN, "Dog extends");
        let dog_t = h.ok(
            db,
            "getDeclaredTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&dog))),
        );
        let bases = h.ok(db, "getBaseTypes", &h.sp(&format!(r#""type":{}"#, num(&dog_t, "id"))));
        assert_eq!(
            arr(&bases).iter().map(|b| h.type_string(db, b)).collect::<Vec<_>>(),
            ["Animal"]
        );
        let props =
            h.ok(db, "getPropertiesOfType", &h.sp(&format!(r#""type":{}"#, num(&dog_t, "id"))));
        assert_eq!(names(&props), ["legs", "name"]);
        let legs = &arr(&props)[0];
        assert_eq!(
            h.ok(
                db,
                "isReadonlySymbol",
                &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(legs)))
            ),
            Value::Bool(true)
        );
        // Members of a file-owned class symbol resolve without a checker, ordered by declaration.
        let members = h.ok(
            db,
            "getMembersOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, TestHost::symbol_ref(&dog)),
        );
        assert_eq!(names(&members), ["legs"]);
        // Type predicates.
        let is_str = h.type_at(db, MAIN_FILE, MAIN, "isStr(");
        let sig = &arr(&h.ok(
            db,
            "getSignaturesOfType",
            &h.sp(&format!(r#""type":{},"kind":0"#, num(&is_str, "id"))),
        ))[0]
            .clone();
        let pred = h.ok(
            db,
            "getTypePredicateOfSignature",
            &h.sp(&format!(r#""signature":{}"#, num(sig, "id"))),
        );
        assert_eq!(num(&pred, "kind"), 1);
        assert_eq!(str_of(field(&pred, "parameterName")), "x");
        assert_eq!(h.type_string(db, field(&pred, "type")), "string");
        // Enum constant values via a declaration node handle.
        let red = h.symbol_at(db, MAIN_FILE, MAIN, "Red =");
        let red_decl = str_of(&arr(field(&red, "declarations"))[0]);
        let value = h.ok(db, "getConstantValue", &h.sp(&format!(r#""location":"{red_decl}""#)));
        assert_eq!(field(&value, "isNumber"), &Value::Bool(true));
        assert_eq!(field(&value, "value"), &Value::Number(1.0));
        // JSDoc.
        let animal = h.symbol_at(db, MAIN_FILE, MAIN, "Animal {");
        let doc = h.ok(
            db,
            "getDocumentationComment",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&animal))),
        );
        assert_eq!(str_of(&doc), "Docs for Animal.");
        let tags = h.ok(
            db,
            "getJsDocTags",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&animal))),
        );
        assert_eq!(str_of(field(&arr(&tags)[0], "name")), "deprecated");
        assert_eq!(str_of(field(&arr(&tags)[0], "text")), "use Dog");
    });
}

#[test]
fn structured_type_shapes_tuple_mapped_conditional_literal() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        // Labeled tuple target.
        let pair = h.symbol_at(db, MAIN_FILE, MAIN, "Pair<A, B> =");
        let pair_t = h.ok(
            db,
            "getDeclaredTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&pair))),
        );
        assert_eq!(field(&pair_t, "isTupleType"), &Value::Bool(true));
        let tuple_target =
            h.ok(db, "getTargetOfType", &h.sp(&format!(r#""objectId":{}"#, num(&pair_t, "id"))));
        assert_eq!(arr(field(&tuple_target, "labeledElementDeclarations")).len(), 2);
        assert_eq!(num(&tuple_target, "fixedLength"), 2);
        // Mapped type components are registered and resolvable.
        let m = h.symbol_at(db, MAIN_FILE, MAIN, "M = ");
        let m_t = h.ok(
            db,
            "getDeclaredTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&m))),
        );
        let tp = h.ok(
            db,
            "getTypeParameterOfMappedType",
            &h.sp(&format!(r#""objectId":{}"#, num(&m_t, "id"))),
        );
        assert_eq!(num(&tp, "id"), num(&m_t, "typeParameter"));
        let ct = h.ok(
            db,
            "getConstraintTypeOfMappedType",
            &h.sp(&format!(r#""objectId":{}"#, num(&m_t, "id"))),
        );
        assert_eq!(h.type_string(db, &ct), "\"a\" | \"b\"");
        assert_eq!(
            h.ok(
                db,
                "getNameTypeOfMappedType",
                &h.sp(&format!(r#""objectId":{}"#, num(&m_t, "id")))
            ),
            Value::Null
        );
        // Conditional type.
        let c = h.symbol_at(db, MAIN_FILE, MAIN, "C<T> =");
        let c_t = h.ok(
            db,
            "getDeclaredTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&c))),
        );
        let check =
            h.ok(db, "getCheckTypeOfType", &h.sp(&format!(r#""objectId":{}"#, num(&c_t, "id"))));
        assert_eq!(h.type_string(db, &check), "T");
        let tru = h.ok(
            db,
            "getTrueTypeOfConditionalType",
            &h.sp(&format!(r#""objectId":{}"#, num(&c_t, "id"))),
        );
        assert_eq!(h.type_string(db, &tru), "1");
        let constraint = h.ok(
            db,
            "getConstraintOfTypeParameter",
            &h.sp(&format!(r#""objectId":{}"#, num(&check, "id"))),
        );
        // Pinned Go (b85298b6) answers with a *different* type parameter `T` of the same symbol (the
        // declared, unconstrained T), whose own constraint is null; tsrs matches (see pinned_go_differential).
        assert_eq!(h.type_string(db, &constraint), "T");
        assert_ne!(num(&constraint, "id"), num(&check, "id"));
        assert_eq!(field(field(&constraint, "symbol"), "id"), field(field(&check, "symbol"), "id"));
        assert_eq!(h.tid(db, "getConstraintOfTypeParameter", "objectId", &constraint), Value::Null);
        // Pinned Go answers null (no error) for a non-type-parameter.
        assert_eq!(h.tid(db, "getConstraintOfTypeParameter", "objectId", &c_t), Value::Null);
        // Literal freshness and widening.
        let lit = h.type_at(db, MAIN_FILE, MAIN, "lit =");
        assert_eq!(field(&lit, "value"), &Value::String("hi".to_string()));
        let regular =
            h.ok(db, "getRegularTypeOfType", &h.sp(&format!(r#""objectId":{}"#, num(&lit, "id"))));
        assert_eq!(h.type_string(db, &regular), "\"hi\"");
        let base =
            h.ok(db, "getBaseTypeOfLiteralType", &h.sp(&format!(r#""type":{}"#, num(&lit, "id"))));
        assert_eq!(h.type_string(db, &base), "string");
        // Wrong-kind property requests fail with the first panic line Go gave before upstream f3a9375b5, without
        // actually panicking the server. Pinned Go now panics with `Invalid type cast`; tsrs keeps the earlier line on
        // purpose (docs/NODE_API.md, Session boundary, known differences).
        let err = h
            .call(db, "getCheckTypeOfType", &h.sp(&format!(r#""objectId":{}"#, num(&lit, "id"))))
            .unwrap_err();
        assert_eq!(err.kind, CheckerErrorKind::Internal);
        assert_eq!(
            err.message,
            "panic: interface conversion: checker.TypeData is *checker.LiteralType, not *checker.ConditionalType"
        );
        let err = h
            .call(db, "getTypesOfType", &h.sp(&format!(r#""objectId":{}"#, num(&lit, "id"))))
            .unwrap_err();
        assert_eq!(err.message, "panic: Unhandled case in Type.Types");
    });
}

#[test]
fn scope_names_exports_intrinsics_and_well_known() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let pos = utf16_pos(MAIN, "r = over");
        let animal = h.ok(
            db,
            "resolveName",
            &h.sp(&format!(
                r#""name":"Animal","file":"{MAIN_FILE}","position":{pos},"meaning":{}"#,
                tsrs_ast::SymbolFlags::Value.bits()
            )),
        );
        assert_eq!(str_of(field(&animal, "name")), "Animal");
        let none = h.ok(
            db,
            "resolveName",
            &h.sp(&format!(
                r#""name":"nope","file":"{MAIN_FILE}","position":{pos},"meaning":{}"#,
                tsrs_ast::SymbolFlags::Value.bits()
            )),
        );
        assert_eq!(none, Value::Null);
        let global = h.ok(
            db,
            "resolveName",
            &h.sp(&format!(r#""name":"Array","meaning":{}"#, tsrs_ast::SymbolFlags::Type.bits())),
        );
        assert_eq!(str_of(field(&global, "name")), "Array");
        assert_eq!(
            num(field(&global, "reference"), "kind"),
            1,
            "merged global lib symbol is snapshot-owned"
        );
        let in_scope = h.ok(
            db,
            "getSymbolsInScope",
            &h.sp(&format!(
                r#""file":"{MAIN_FILE}","position":{pos},"meaning":{}"#,
                tsrs_ast::SymbolFlags::Value.bits()
            )),
        );
        let scope_names = names(&in_scope);
        assert!(
            scope_names.iter().any(|n| n == "box") && scope_names.iter().any(|n| n == "ünïcödé")
        );
        let err = h.call(db, "getSymbolsInScope", &h.sp(r#""meaning":1"#)).unwrap_err();
        assert_eq!(err.kind, CheckerErrorKind::Client);
        // Module symbol and its exports (checker ordering).
        let module = h.ok(db, "getSymbolOfSourceFile", &h.sp(&format!(r#""file":"{MAIN_FILE}""#)));
        let exports = h.ok(
            db,
            "getExportsOfModule",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&module))),
        );
        let export_names = names(&exports);
        for n in ["Animal", "Color", "Dog", "box", "over", "p", "r"] {
            assert!(export_names.iter().any(|e| e == n), "{n} missing from {export_names:?}");
        }
        let member = h.ok(
            db,
            "getMemberInModuleExports",
            &h.sp(&format!(r#""symbol":{},"name":"Dog""#, TestHost::symbol_ref(&module))),
        );
        assert_eq!(str_of(field(&member, "name")), "Dog");
        // Intrinsics.
        for (method, expected) in [
            ("getAnyType", "any"),
            ("getNumberType", "number"),
            ("getNeverType", "never"),
            ("getUnknownType", "unknown"),
            ("getESSymbolType", "symbol"),
            ("getNonPrimitiveType", "object"),
        ] {
            let t = h.ok(db, method, &h.sp(""));
            assert_eq!(h.type_string(db, &t), expected, "{method}");
            assert_eq!(str_of(field(&t, "intrinsicName")), expected);
        }
        let wk = h.ok(db, "getWellKnownSymbols", &h.sp(""));
        assert!(
            num(&wk, "unknown") != 0 && num(&wk, "undefined") != 0 && num(&wk, "arguments") != 0
        );
        let sigs = h.ok(db, "getWellKnownSignatures", &h.sp(""));
        assert!(num(&sigs, "unknown") != 0);
    });
}

#[test]
fn handle_validation_stale_cross_project_and_release() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let t = h.type_at(db, MAIN_FILE, MAIN, "box:");
        let id = num(&t, "id");
        // Unknown type id, wrong project, wrong snapshot, malformed params.
        assert_eq!(
            h.call(db, "getTypeArguments", &h.sp(r#""type":999999"#)).unwrap_err().kind,
            CheckerErrorKind::Client
        );
        let other_project = format!(r#"{{"snapshot":{},"project":999999,"type":{id}}}"#, h.handle);
        assert_eq!(
            h.call(db, "getTypeArguments", &other_project).unwrap_err().kind,
            CheckerErrorKind::Client
        );
        let other_snapshot =
            format!(r#"{{"snapshot":{},"project":{},"type":{id}}}"#, h.handle + 1000, h.project.0);
        assert_eq!(
            h.call(db, "getTypeArguments", &other_snapshot).unwrap_err().kind,
            CheckerErrorKind::Client
        );
        assert_eq!(
            h.call(db, "getTypeArguments", &h.sp(r#""type":"x""#)).unwrap_err().kind,
            CheckerErrorKind::InvalidRequest
        );
        assert_eq!(
            h.call(db, "getTypeArguments", &h.sp(r#""type":-1"#)).unwrap_err().kind,
            CheckerErrorKind::InvalidRequest
        );
        assert_eq!(
            h.call(db, "getTypeArguments", "[]").unwrap_err().kind,
            CheckerErrorKind::InvalidRequest
        );
        assert_eq!(
            h.call(db, "getSymbolAtLocation", &h.sp(r#""location":"garbage""#)).unwrap_err().kind,
            CheckerErrorKind::Client
        );
        // Snapshot symbol reference that names a different snapshot.
        let global = h.ok(
            db,
            "resolveName",
            &h.sp(&format!(r#""name":"Array","meaning":{}"#, tsrs_ast::SymbolFlags::Type.bits())),
        );
        let mut forged = TestHost::symbol_ref(&global);
        forged = forged.replace(
            &format!(r#""snapshot":{}"#, h.handle),
            &format!(r#""snapshot":{}"#, h.handle + 1),
        );
        assert_eq!(
            h.call(db, "getTypeOfSymbol", &h.sp(&format!(r#""symbol":{forged}"#)))
                .unwrap_err()
                .kind,
            CheckerErrorKind::Client
        );
        // After release every handle is rejected.
        h.registry.release();
        assert_eq!(
            h.call(db, "getTypeArguments", &h.sp(&format!(r#""type":{id}"#))).unwrap_err().kind,
            CheckerErrorKind::Client
        );
    });
}

#[test]
fn replaced_api_checker_makes_old_handles_stale() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let t = h.type_at(db, MAIN_FILE, MAIN, "box:");
        let id = num(&t, "id") as u32;
        let checker_id = h.registry.project_checker_id(h.project);
        assert_ne!(checker_id, 0);
        h.registry.validate_type(h.project, id, checker_id).unwrap();
        let err = h.registry.validate_type(h.project, id, checker_id + 1).unwrap_err();
        assert!(err.message.contains("stale"), "{err}");
        h.registry.release();
        let err = h.registry.validate_type(h.project, id, checker_id).unwrap_err();
        assert!(err.message.contains("released"), "{err}");
    });
}

#[test]
fn unowned_methods_fall_through() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let params = json::unmarshal(&h.sp("")).unwrap();
        for method in ["getSourceFile", "createSnapshot", "emit", "printNode"] {
            assert!(handle(db, &h, method, &params).is_none(), "{method}");
        }
    });
}

#[test]
fn merged_symbol_checker_methods() {
    tsrs_compiler::with_session(|db| {
        let h = TestHost::new(
            db,
            &[
                ("/p/tsconfig.json", r#"{"files":["/p/a.ts","/p/b.ts"]}"#),
                ("/p/a.ts", "namespace Merged { export const a = 1; }"),
                ("/p/b.ts", "namespace Merged { export const b = 1; }"),
            ],
        );
        let a = h.program().get_source_file("/p/a.ts").unwrap().statements().nodes()[0];
        let b = h.program().get_source_file("/p/b.ts").unwrap().statements().nodes()[0];
        let raw_a =
            tsrs_api::checker::setup::file_symbol_response(&h, a.symbol().unwrap()).unwrap();
        let raw_b =
            tsrs_api::checker::setup::file_symbol_response(&h, b.symbol().unwrap()).unwrap();
        assert_ne!(field(&raw_a, "reference"), field(&raw_b, "reference"));

        let node_a = h.node_handle(a).unwrap();
        let node_b = h.node_handle(b).unwrap();
        let merged = h.ok(
            db,
            "getSymbolOfDeclarationForChecker",
            &h.sp(&format!(r#""location":"{node_a}""#)),
        );
        for (method, params) in [
            ("getSymbolOfDeclarationForChecker", h.sp(&format!(r#""location":"{node_b}""#))),
            ("getSymbolOfNode", h.sp(&format!(r#""location":"{node_a}""#))),
            ("getMergedSymbol", h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&raw_a)))),
            ("getMergedSymbol", h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&raw_b)))),
            ("getMergedSymbol", h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&merged)))),
        ] {
            assert_eq!(
                field(&h.ok(db, method, &params), "reference"),
                field(&merged, "reference"),
                "{method}"
            );
        }
        let name = h.node_handle(a.as_module_declaration().name()).unwrap();
        let file =
            h.node_handle(h.program().get_source_file("/p/a.ts").unwrap().as_node()).unwrap();
        for location in [name, file] {
            assert_eq!(
                h.ok(db, "getSymbolOfNode", &h.sp(&format!(r#""location":"{location}""#))),
                Value::Null
            );
        }
        assert_eq!(
            h.ok(
                db,
                "getParentOfSymbolForChecker",
                &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&merged)))
            ),
            Value::Null
        );
        let member = a.symbol().unwrap().exports().unwrap().lookup("a").unwrap();
        let member = tsrs_api::checker::setup::file_symbol_response(&h, member).unwrap();
        let parent = h.ok(
            db,
            "getParentOfSymbolForChecker",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&member))),
        );
        assert_eq!(field(&parent, "reference"), field(&merged, "reference"));
    });
}

#[test]
fn late_bound_symbol_checker_methods() {
    tsrs_compiler::with_session(|db| {
        let h = TestHost::new(
            db,
            &[
                ("/p/tsconfig.json", r#"{"files":["/p/computed.ts"]}"#),
                (
                    "/p/computed.ts",
                    "declare const key: unique symbol;\nclass Container { [key] = 1; ordinary = 2; }",
                ),
            ],
        );
        let file = h.program().get_source_file("/p/computed.ts").unwrap();
        let class = file.statements().nodes()[1];
        let members = class.as_class_declaration().members().nodes();
        let computed = members[0];
        let ordinary = members[1];
        let raw =
            tsrs_api::checker::setup::file_symbol_response(&h, computed.symbol().unwrap()).unwrap();
        let late = h.ok(
            db,
            "getSymbolOfDeclarationForChecker",
            &h.sp(&format!(r#""location":"{}""#, h.node_handle(computed).unwrap())),
        );
        assert_ne!(field(&raw, "reference"), field(&late, "reference"));
        let through_node = h.ok(
            db,
            "getSymbolOfNode",
            &h.sp(&format!(r#""location":"{}""#, h.node_handle(computed).unwrap())),
        );
        assert_eq!(field(&through_node, "reference"), field(&late, "reference"));
        let container = h.ok(
            db,
            "getSymbolOfDeclarationForChecker",
            &h.sp(&format!(r#""location":"{}""#, h.node_handle(class).unwrap())),
        );
        let parent = h.ok(
            db,
            "getParentOfSymbolForChecker",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&late))),
        );
        assert_eq!(field(&parent, "reference"), field(&container, "reference"));
        let ordinary_checker = h.ok(
            db,
            "getSymbolOfDeclarationForChecker",
            &h.sp(&format!(r#""location":"{}""#, h.node_handle(ordinary).unwrap())),
        );
        let ordinary_raw =
            tsrs_api::checker::setup::file_symbol_response(&h, ordinary.symbol().unwrap()).unwrap();
        assert_eq!(field(&ordinary_checker, "reference"), field(&ordinary_raw, "reference"));
    });
}

impl<'db> TestHost<'db> {
    /// Handle of the `levels`-th ancestor of the token touching `needle`.
    fn ancestor_handle_at(&self, needle: &str, levels: usize) -> String {
        let sf = self.program().get_source_file(MAIN_FILE).unwrap();
        let pos = u32::try_from(MAIN.find(needle).unwrap())
            .expect("test source fits in a source position");
        let mut node = tsrs_astnav::get_touching_property_name(sf, pos);
        node = (0..levels).fold(node, |mut node, _| {
            node = node.parent().unwrap();

            node
        });
        self.node_handle(node).unwrap()
    }

    fn declared(&self, db: tsrs_compiler::ProgramDb<'db>, needle: &str) -> Value {
        let s = self.symbol_at(db, MAIN_FILE, MAIN, needle);
        self.ok(
            db,
            "getDeclaredTypeOfSymbol",
            &self.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&s))),
        )
    }

    fn sig0(&self, db: tsrs_compiler::ProgramDb<'db>, t: &Value) -> Value {
        arr(&self.ok(
            db,
            "getSignaturesOfType",
            &self.sp(&format!(r#""type":{},"kind":0"#, num(t, "id"))),
        ))[0]
            .clone()
    }

    fn tid(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        method: &str,
        field_name: &str,
        t: &Value,
    ) -> Value {
        self.ok(db, method, &self.sp(&format!(r#""{field_name}":{}"#, num(t, "id"))))
    }
}

#[test]
fn custom_file_scope_releases_after_lookup_and_on_missing_symbol() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let module = h.ok(db, "getSymbolOfSourceFile", &h.sp(&format!(r#""file":"{MAIN_FILE}""#)));
        let reference = field(&module, "reference");
        let descriptor = field(reference, "file");
        let exports = h.ok(
            db,
            "getExportsOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, TestHost::symbol_ref(&module)),
        );
        assert_eq!(h.file_releases.get(), 1);
        let first = &arr(&exports)[0];
        assert_eq!(field(field(first, "reference"), "file"), descriptor);
        let parent = h.ok(
            db,
            "getParentOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, TestHost::symbol_ref(first)),
        );
        assert_eq!(parent, module);
        assert_eq!(h.file_releases.get(), 2);

        let missing = format!(
            r#"{{"symbol":{{"kind":{},"file":{},"id":0}}}}"#,
            num(reference, "kind"),
            json::marshal(descriptor).unwrap(),
        );
        let error = h.call(db, "getParentOfSymbol", &missing).unwrap_err();
        assert_eq!(error.message, "symbol 0 not found in source file");
        assert_eq!(h.file_releases.get(), 3);
    });
}

#[test]
fn locations_batches_and_symbol_relations() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let b = h.handle_at(MAIN_FILE, MAIN, "box.value");
        let pp = h.handle_at(MAIN_FILE, MAIN, "p[1]");
        let syms =
            h.ok(db, "getSymbolsAtLocations", &h.sp(&format!(r#""locations":["{b}","{pp}"]"#)));
        assert_eq!(names(&syms), ["box", "p"]);
        let one = h.ok(db, "getSymbolAtLocation", &h.sp(&format!(r#""location":"{b}""#)));
        assert_eq!(str_of(field(&one, "name")), "box");
        let t = h.ok(db, "getTypeAtLocation", &h.sp(&format!(r#""location":"{b}""#)));
        assert_eq!(h.type_string(db, &t), "Box<number>");
        let ts = h.ok(db, "getTypeAtLocations", &h.sp(&format!(r#""locations":["{b}","{pp}"]"#)));
        assert_eq!(
            arr(&ts).iter().map(|t| h.type_string(db, t)).collect::<Vec<_>>(),
            ["Box<number>", "Pair<string, U>"]
        );
        let modules = h.ok(
            db,
            "getSymbolsOfSourceFiles",
            &h.sp(r#""files":["/p/main.ts",{"uri":"file:///p/types.d.ts"}]"#),
        );
        assert_eq!(names(&modules), ["\"/p/main\"", "\"/p/types\""]);
        // File-owned relations resolve without a snapshot.
        let dog_t = h.declared(db, "Dog extends");
        let legs = arr(&h.ok(
            db,
            "getPropertiesOfType",
            &h.sp(&format!(r#""type":{}"#, num(&dog_t, "id"))),
        ))[0]
            .clone();
        let parent = h.ok(
            db,
            "getParentOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, TestHost::symbol_ref(&legs)),
        );
        assert_eq!(str_of(field(&parent, "name")), "Dog");
        let module = h.ok(db, "getSymbolOfSourceFile", &h.sp(&format!(r#""file":"{MAIN_FILE}""#)));
        let exports = h.ok(
            db,
            "getExportsOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, TestHost::symbol_ref(&module)),
        );
        let export_names = names(&exports);
        assert_eq!(
            &export_names[..3],
            ["Pair", "U", "over"],
            "file-owned tables are ordered by declaration position"
        );
        assert!(export_names.iter().any(|n| n == "uni"));
        // Local symbol -> export symbol.
        let scope = h.ok(
            db,
            "getSymbolsInScope",
            &h.sp(&format!(
                r#""file":"{MAIN_FILE}","position":{},"meaning":{}"#,
                utf16_pos(MAIN, "box.value"),
                tsrs_ast::SymbolFlags::Value.bits()
            )),
        );
        let local_box =
            arr(&scope).iter().find(|s| str_of(field(s, "name")) == "box").unwrap().clone();
        let es = h.ok(
            db,
            "getExportSymbolOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, TestHost::symbol_ref(&local_box)),
        );
        let es2 = h.ok(
            db,
            "getExportSymbolOfSymbolForChecker",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&local_box))),
        );
        // Pinned Go: the local symbol (ExportValue, file-owned) maps to the exported variable `box` (flags 2).
        assert_eq!(num(&local_box, "flags"), tsrs_ast::SymbolFlags::ExportValue.bits() as u64);
        for exported in [&es, &es2] {
            assert_eq!(str_of(field(exported, "name")), "box");
            assert_eq!(
                num(exported, "flags"),
                tsrs_ast::SymbolFlags::BlockScopedVariable.bits() as u64
            );
        }
        // Shorthand, export specifier, references, narrowed type at location.
        let shorthand = h.ancestor_handle_at("box };", 1);
        let v = h.ok(
            db,
            "getShorthandAssignmentValueSymbol",
            &h.sp(&format!(r#""location":"{shorthand}""#)),
        );
        assert_eq!(str_of(field(&v, "name")), "box");
        let spec = h.ancestor_handle_at("ünïcödé as uni", 1);
        let local = h.ok(
            db,
            "getExportSpecifierLocalTargetSymbol",
            &h.sp(&format!(r#""location":"{spec}""#)),
        );
        assert_eq!(str_of(field(&local, "name")), "ünïcödé");
        let box_sym = h.symbol_at(db, MAIN_FILE, MAIN, "box:");
        let refs = h.ok(
            db,
            "getReferencesToSymbolInFile",
            &h.sp(&format!(r#""file":"{MAIN_FILE}","symbol":{}"#, TestHost::symbol_ref(&box_sym))),
        );
        assert!(arr(&refs).len() >= 3, "{}", json::marshal(&refs).unwrap());
        let at = h.ok(
            db,
            "getTypeOfSymbolAtLocation",
            &h.sp(&format!(r#""symbol":{},"location":"{b}""#, TestHost::symbol_ref(&box_sym))),
        );
        assert_eq!(h.type_string(db, &at), "Box<number>");
        let maybe = h.symbol_at(db, MAIN_FILE, MAIN, "maybe:");
        let nm = h.ok(
            db,
            "getNonMissingTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&maybe))),
        );
        assert_eq!(h.type_string(db, &nm), "string | undefined");
        // Instantiated property -> target symbol; type of property.
        let box_t = h.type_at(db, MAIN_FILE, MAIN, "box:");
        let value = h.ok(
            db,
            "getPropertyOfType",
            &h.sp(&format!(r#""type":{},"name":"value""#, num(&box_t, "id"))),
        );
        let target = h.ok(
            db,
            "getTargetSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&value))),
        );
        assert_eq!(str_of(field(&target, "name")), "value");
        let vt = h.ok(
            db,
            "getTypeOfPropertyOfType",
            &h.sp(&format!(r#""type":{},"name":"value""#, num(&box_t, "id"))),
        );
        assert_eq!(h.type_string(db, &vt), "number");
        let sym_of_type = h.tid(db, "getSymbolOfType", "objectId", &box_t);
        assert_eq!(str_of(field(&sym_of_type, "name")), "Box");
    });
}

#[test]
fn type_structure_accessors() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let box_target =
            h.tid(db, "getTargetOfType", "objectId", &h.type_at(db, MAIN_FILE, MAIN, "box:"));
        // Go nil slice → [] under encoding/json v2.
        assert_eq!(
            h.tid(db, "getOuterTypeParametersOfType", "objectId", &box_target),
            Value::Array(Vec::new())
        );
        let local = h.tid(db, "getLocalTypeParametersOfType", "objectId", &box_target);
        assert_eq!(h.type_string(db, &arr(&local)[0]), "T");
        let this_t = h.tid(db, "getThisTypeOfType", "objectId", &box_target);
        assert_eq!(field(&this_t, "isThisType"), &Value::Bool(true));
        let p = h.type_at(db, MAIN_FILE, MAIN, "p:");
        let alias_args = h.tid(db, "getAliasTypeArgumentsOfType", "objectId", &p);
        assert_eq!(
            arr(&alias_args).iter().map(|t| h.type_string(db, t)).collect::<Vec<_>>(),
            ["string", "U"]
        );
        let ia = h.declared(db, "IA<T, K");
        assert_eq!(h.type_string(db, &h.tid(db, "getObjectTypeOfType", "objectId", &ia)), "T");
        let k = h.tid(db, "getIndexTypeOfType", "objectId", &ia);
        assert_eq!(h.type_string(db, &k), "K");
        let k_base = h.tid(db, "getBaseConstraintOfType", "type", &k);
        assert_eq!(h.type_string(db, &k_base), "string | number | symbol");
        let c = h.declared(db, "C<T> =");
        assert_eq!(h.type_string(db, &h.tid(db, "getExtendsTypeOfType", "objectId", &c)), "string");
        assert_eq!(
            h.type_string(db, &h.tid(db, "getFalseTypeOfConditionalType", "objectId", &c)),
            "2"
        );
        let m = h.declared(db, "M = ");
        assert_eq!(
            h.type_string(db, &h.tid(db, "getTemplateTypeOfMappedType", "objectId", &m)),
            "K"
        );
        let lit = h.type_at(db, MAIN_FILE, MAIN, "lit =");
        let fresh = h.tid(db, "getFreshTypeOfType", "objectId", &lit);
        assert_eq!(h.type_string(db, &fresh), "\"hi\"");
        assert_eq!(num(&fresh, "id"), num(&lit, "freshType"));
        assert_eq!(num(&regular_of(db, &h, &fresh), "id"), num(&lit, "regularType"));
        let wd = h.declared(db, "WithDefault<T");
        let tp = arr(&h.tid(db, "getTypeParametersOfType", "objectId", &wd))[0].clone();
        assert_eq!(
            h.type_string(db, &h.tid(db, "getDefaultFromTypeParameter", "objectId", &tp)),
            "string"
        );
        let up = h.declared(db, "Up = ");
        assert_eq!(h.type_string(db, &up), "\"A\"");
        let tl = h.declared(db, "TL = ");
        assert_eq!(field(&tl, "texts"), &json::unmarshal(r#"["x",""]"#).unwrap());
        assert_eq!(
            arr(&h.tid(db, "getTypesOfType", "objectId", &tl))
                .iter()
                .map(|t| h.type_string(db, t))
                .collect::<Vec<_>>(),
            ["string"]
        );
        // Substitution type: `T` in the true branch of `T extends string ? Box<T> : never`.
        let t_ref = h.ancestor_handle_at("T> : never", 1);
        let sub = h.ok(db, "getTypeFromTypeNode", &h.sp(&format!(r#""location":"{t_ref}""#)));
        assert_ne!(num(&sub, "flags") as u32 & tsrs_checker::TypeFlags::Substitution.bits(), 0);
        assert_eq!(
            num(&sub, "baseType"),
            num(&h.tid(db, "getBaseTypeOfType", "objectId", &sub), "id")
        );
        assert_eq!(h.type_string(db, &h.tid(db, "getBaseTypeOfType", "objectId", &sub)), "T");
        assert_eq!(
            h.type_string(db, &h.tid(db, "getConstraintOfType", "objectId", &sub)),
            "string"
        );
        let arr_node = h.ancestor_handle_at("number[] = []", 1);
        let arr_t = h.ok(db, "getTypeFromTypeNode", &h.sp(&format!(r#""location":"{arr_node}""#)));
        assert_eq!(h.type_string(db, &arr_t), "number[]");
        assert_eq!(h.tid(db, "isArrayType", "type", &arr_t), Value::Bool(true));
        assert_eq!(h.tid(db, "isArrayLikeType", "type", &arr_t), Value::Bool(true));
        assert_eq!(
            h.tid(db, "isArrayType", "type", &h.type_at(db, MAIN_FILE, MAIN, "box:")),
            Value::Bool(false)
        );
    });
}

#[test]
fn checker_operations_on_types_and_signatures() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let aw = h.type_at(db, MAIN_FILE, MAIN, "aw()");
        let ret = h.tid(db, "getReturnTypeOfSignature", "objectId", &h.sig0(db, &aw));
        assert_eq!(h.type_string(db, &ret), "Promise<number>");
        assert_eq!(h.type_string(db, &h.tid(db, "getAwaitedType", "type", &ret)), "number");
        let maybe = h.type_at(db, MAIN_FILE, MAIN, "maybe:");
        assert_eq!(
            h.type_string(db, &h.tid(db, "getNonNullableType", "objectId", &maybe)),
            "string"
        );
        let lit = h.type_at(db, MAIN_FILE, MAIN, "lit =");
        assert_eq!(h.type_string(db, &h.tid(db, "getWidenedType", "type", &lit)), "\"hi\"");
        let num_t = h.ok(db, "getNumberType", &h.sp(""));
        assert_eq!(h.type_string(db, &h.tid(db, "getApparentType", "objectId", &num_t)), "Number");
        let u = h.declared(db, "U = ");
        assert_eq!(h.type_string(db, &h.tid(db, "getReducedType", "objectId", &u)), "U");
        let str_t = h.ok(db, "getStringType", &h.sp(""));
        let apparent = h.tid(db, "getApparentPropertiesOfType", "objectId", &str_t);
        assert!(names(&apparent).iter().any(|n| n == "length"));
        // Signatures: this parameter, rest type, type parameter at position, target of instantiation.
        let with_this = h.sig0(db, &h.type_at(db, MAIN_FILE, MAIN, "withThis("));
        let this_p = h.ok(
            db,
            "getThisParameterOfSignature",
            &h.sp(&format!(r#""objectId":{}"#, num(&with_this, "id"))),
        );
        assert_eq!(str_of(field(&this_p, "name")), "this");
        let rest = h.sig0(db, &h.type_at(db, MAIN_FILE, MAIN, "rest("));
        assert_eq!(
            h.type_string(
                db,
                &h.ok(
                    db,
                    "getRestTypeOfSignature",
                    &h.sp(&format!(r#""signature":{}"#, num(&rest, "id")))
                )
            ),
            "number",
            "rest type is the rest element type (tryGetRestTypeOfSignature)"
        );
        let tpa = h.ok(
            db,
            "getTypeParameterAtPosition",
            &h.sp(&format!(r#""signature":{},"index":1"#, num(&rest, "id"))),
        );
        assert_eq!(
            h.type_string(db, &tpa),
            "number",
            "getTypeAtPosition of a rest position is the element type"
        );
        let make_call = h.ancestor_handle_at("make(1)", 1);
        let resolved =
            h.ok(db, "getResolvedSignature", &h.sp(&format!(r#""location":"{make_call}""#)));
        assert_ne!(num(&resolved, "target"), 0);
        let target = h.ok(
            db,
            "getTargetOfSignature",
            &h.sp(&format!(r#""objectId":{}"#, num(&resolved, "id"))),
        );
        assert_eq!(num(&target, "id"), num(&resolved, "target"));
        let decl = str_of(
            &arr(field(&h.symbol_at(db, MAIN_FILE, MAIN, "over(x: string)"), "declarations"))[0],
        );
        let from_decl =
            h.ok(db, "getSignatureFromDeclaration", &h.sp(&format!(r#""location":"{decl}""#)));
        assert_eq!(
            h.type_string(db, &h.tid(db, "getReturnTypeOfSignature", "objectId", &from_decl)),
            "string"
        );
        // Contextual typing.
        let arrow = h.ancestor_handle_at("n) => {}", 2);
        let ctx = h.ok(db, "getContextualType", &h.sp(&format!(r#""location":"{arrow}""#)));
        assert_eq!(h.type_string(db, &ctx), "(n: number) => void");
        assert_eq!(
            h.ok(db, "isContextSensitive", &h.sp(&format!(r#""location":"{arrow}""#))),
            Value::Bool(true)
        );
        let one = h.ancestor_handle_at("1, 2]", 0);
        assert_eq!(
            h.ok(db, "isContextSensitive", &h.sp(&format!(r#""location":"{one}""#))),
            Value::Bool(false)
        );
        let map_call = h.ancestor_handle_at("map(x", 2);
        let arg_ctx = h.ok(
            db,
            "getContextualTypeForArgument",
            &h.sp(&format!(r#""location":"{map_call}","index":0"#)),
        );
        assert_eq!(
            h.type_string(db, &arg_ctx),
            "(value: number, index: number, array: number[]) => number"
        );
        // Remaining intrinsics and flags-driven display.
        for (method, expected) in [
            ("getBooleanType", "boolean"),
            ("getVoidType", "void"),
            ("getUndefinedType", "undefined"),
            ("getNullType", "null"),
            ("getBigIntType", "bigint"),
        ] {
            assert_eq!(h.type_string(db, &h.ok(db, method, &h.sp(""))), expected, "{method}");
        }
        let big = h.type_at(db, MAIN_FILE, MAIN, "big =");
        assert_eq!(field(&big, "value"), &Value::String("10".to_string()));
        let no_trunc = h.ok(
            db,
            "typeToString",
            &h.sp(&format!(
                r#""type":{},"flags":{}"#,
                num(&u, "id"),
                tsrs_checker::TypeFormatFlags::InTypeAlias.bits()
            )),
        );
        assert_eq!(str_of(&no_trunc), "string | number");
    });
}

#[test]
fn language_service_backed_methods() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        // getSignatureUsages: usages of the overloaded `over` (declarations excluded, call attached).
        let over = h.symbol_at(db, MAIN_FILE, MAIN, "over(x: string)");
        let decl = str_of(&arr(field(&over, "declarations"))[0]);
        let usages = h.ok(db, "getSignatureUsages", &h.sp(&format!(r#""signatureDecl":"{decl}""#)));
        let usages = arr(&usages);
        assert_eq!(usages.len(), 1, "{}", json::marshal(&Value::Array(usages.clone())).unwrap());
        assert_eq!(str_of(field(&usages[0], "call")), h.ancestor_handle_at("over(42)", 1));
        // getReferencedSymbolsForNode on the `box` declaration name.
        let name = h.handle_at(MAIN_FILE, MAIN, "box:");
        let pos = MAIN.find("box:").unwrap();
        let refs = h.ok(
            db,
            "getReferencedSymbolsForNode",
            &h.sp(&format!(r#""node":"{name}","position":{pos}"#)),
        );
        let entry = &arr(&refs)[0];
        assert_eq!(str_of(field(field(entry, "symbol"), "name")), "box");
        assert!(arr(field(entry, "references")).len() >= 3);
        // Completions after `box.` with symbols.
        let at = utf16_pos(MAIN, "box.value") + 4;
        let list = h.ok(
            db,
            "getCompletionsAtPosition",
            &h.sp(&format!(r#""file":"{MAIN_FILE}","position":{at},"includeSymbol":true"#)),
        );
        let value = arr(field(&list, "entries"))
            .iter()
            .find(|e| str_of(field(e, "name")) == "value")
            .expect("value completion")
            .clone();
        assert_eq!(str_of(field(field(&value, "symbol"), "name")), "value");
        assert_eq!(field(&list, "isIncomplete"), &Value::Bool(false));
        let missing =
            h.ok(db, "getCompletionsAtPosition", &h.sp(r#""file":"/p/nope.ts","position":0"#));
        assert_eq!(missing, Value::Null);
        // Import adder: import `helper` from ./other into main.ts.
        let helper = h.symbol_at(db, "/p/other.ts", OTHER, "helper");
        let edits = h.ok(
            db,
            "getImportAdderEdits",
            &h.sp(&format!(
                r#""file":"{MAIN_FILE}","actions":[{{"kind":"importSymbol","symbol":{}}}]"#,
                TestHost::symbol_ref(&helper)
            )),
        );
        let edits = arr(&edits);
        assert_eq!(edits.len(), 1, "{}", json::marshal(&Value::Array(edits.clone())).unwrap());
        assert!(
            str_of(field(&edits[0], "newText")).contains("helper"),
            "{}",
            json::marshal(&edits[0]).unwrap()
        );
        let bad = h
            .call(
                db,
                "getImportAdderEdits",
                &h.sp(&format!(r#""file":"{MAIN_FILE}","actions":[{{"kind":"nope"}}]"#)),
            )
            .unwrap_err();
        assert_eq!(bad.kind, CheckerErrorKind::Client);
    });
}

#[test]
fn core_session_hook_maps_errors_and_encodings() {
    tsrs_compiler::with_session(|db| {
        use tsrs_api::handler::{ErrorKind, Handler};
        let fs: Arc<dyn FS> =
            Arc::new(bundled::wrap_fs(vfstest::from_map(Vec::<(String, String)>::new(), true)));
        let session = tsrs_api::session::Session::new(
            db,
            tsrs_api::session::SessionOptions {
                cwd: "/".to_string(),
                default_library_path: bundled::lib_path(),
                fs,
                binary_responses: false,
                run_external_code: false,
                content_mapper_spawner: None,
            },
        );
        let err = session
            .handle_request(
                "getTypeAtPosition",
                br#"{"snapshot":1,"project":1,"file":"/p/a.ts","position":0}"#,
            )
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ClientError, "{err}");
        let err = session.handle_request("getTypeAtPosition", br#"{"snapshot":"x"}"#).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest, "{err}");
        let err = session.handle_request("getTypeAtPosition", b"[1]").unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest, "{err}");
        assert_eq!(tsrs_api::checker::base64_encode(b""), "");
        assert_eq!(tsrs_api::checker::base64_encode(b"f"), "Zg==");
        assert_eq!(tsrs_api::checker::base64_encode(b"fo"), "Zm8=");
        assert_eq!(tsrs_api::checker::base64_encode(b"foobar"), "Zm9vYmFy");
    });
}

/// Differential check against the Go API session (microsoft/TypeScript 6b2907c5, tsc/internal/api).
/// `testdata/go_probe/go_probe_6b2907c5.jsonl` is produced by `testdata/go_probe/regen.sh`, which runs
/// `testdata/go_probe/zz_tsrs_probe_test.go` inside the pinned reference checkout against Go's
/// `Session.HandleRequest` with the same fixture (`testdata/go_probe/fixture`) and needles; `probe_lines`
/// issues the same request sequence through the tsrs handlers. Results are compared as JSON values (not
/// bytes), with two explicit, narrow exceptions:
/// * `objectFlags` are compared with only `ObjectFlags::MembersResolved` (1 << 21) masked out: it is a
///   lazily set cache bit (Go reports different values for the same type at "box:" and "box.value"). The
///   raw differences are collected and must be confined to that bit.
/// * `err.badType` (a string where a type id is expected): both are `api: invalid request: ...`, but
///   tsrs says `field "type": expected an unsigned integer in range` while Go prints its json/v2 decoder
///   error (whose wording itself varied between Go runs: "unable to unmarshal" / "cannot unmarshal").
///
/// Process-wide symbol ids are reported as identity booleans on both sides. Set
/// `TSRS_CHECKER_PROBE_OUT=<file>` to dump the tsrs lines.
#[test]
fn pinned_go_differential() {
    const MEMBERS_RESOLVED: u64 = 1 << 21;
    assert_eq!(MEMBERS_RESOLVED as u32, tsrs_checker::ObjectFlags::MembersResolved.bits());
    let lines = probe_lines();
    if let Ok(out) = std::env::var("TSRS_CHECKER_PROBE_OUT") {
        std::fs::write(out, lines.join("\n") + "\n").unwrap();
    }
    let golden = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/checker/testdata/go_probe/go_probe_6b2907c5.jsonl"
    ));
    // Returns (query, result with objectFlags masked, raw objectFlags).
    let parse = |l: &str| -> (String, Value, Option<u64>) {
        let v = json::unmarshal(l).unwrap();
        let q = str_of(field(&v, "q"));
        let mut r = field(&v, "r").clone();
        let mut raw = None;
        if let Value::Object(o) = &mut r
            && let Some(Value::Number(f)) = o.get("objectFlags").cloned()
        {
            raw = Some(f as u64);
            o.insert(
                "objectFlags".to_string(),
                Value::Number((f as u64 & !MEMBERS_RESOLVED) as f64),
            );
        }
        (q, r, raw)
    };
    let ours: rustc_hash::FxHashMap<String, (Value, Option<u64>)> =
        lines.iter().map(|l| parse(l)).map(|(q, r, raw)| (q, (r, raw))).collect();
    let mut compared = 0;
    let mut diffs = Vec::new();
    let mut raw_object_flag_diffs = Vec::new();
    for line in golden.lines().filter(|l| !l.is_empty()) {
        let (q, go, go_raw) = parse(line);
        let (rs, rs_raw) =
            ours.get(&q).cloned().unwrap_or((Value::String("<missing>".to_string()), None));
        compared += 1;
        if go_raw != rs_raw {
            raw_object_flag_diffs.push(format!("{q}: go={go_raw:?} rs={rs_raw:?}"));
        }
        let same = match q.as_str() {
            "err.badType" => {
                str_of(&rs).starts_with("api: invalid request: ")
                    && str_of(&go).starts_with("api: invalid request: ")
            }
            _ => rs == go,
        };
        if !same {
            diffs.push(format!(
                "{q}\n  go: {}\n  rs: {}",
                json::marshal(&go).unwrap(),
                json::marshal(&rs).unwrap()
            ));
        }
    }
    eprintln!("raw objectFlags differences (MembersResolved only): {raw_object_flag_diffs:?}");
    assert_eq!(compared, 71);
    assert!(diffs.is_empty(), "{} differences from pinned Go:\n{}", diffs.len(), diffs.join("\n"));
}

fn probe_lines() -> Vec<String> {
    tsrs_compiler::with_session(|db| {
        let h = TestHost::with_configs(
            db,
            &[
                ("/p/tsconfig.json", TSCONFIG),
                ("/p/main.ts", MAIN),
                ("/p/types.d.ts", TYPES),
                ("/p/other.ts", OTHER),
                ("/q/tsconfig.json", r#"{"files":["q.ts"]}"#),
                ("/q/q.ts", "export const q: number = 1;\n"),
            ],
            &["/p/tsconfig.json", "/q/tsconfig.json"],
        );
        let mut lines = Vec::new();
        let mut emit = |q: &str, r: Value| {
            let mut o = tsrs_api::checker::json::obj();
            o.set("q", Value::String(q.to_string()));
            o.set("r", r);
            lines.push(json::marshal(&o.build()).unwrap());
        };
        let get = |v: &Value, k: &str| -> Value {
            match v {
                Value::Object(o) => o.get(k).cloned().unwrap_or(Value::Null),
                _ => Value::Null,
            }
        };
        let res = |r: CheckerResult<Value>| -> (Value, String) {
            match r {
                Ok(v) => (v, String::new()),
                Err(e) => (Value::Null, e.to_string()),
            }
        };
        let ts = |t: &Value| -> Value {
            if *t == Value::Null {
                return Value::Null;
            }
            match h.call(db, "typeToString", &h.sp(&format!(r#""type":{}"#, num(t, "id")))) {
                Ok(v) => v,
                Err(e) => Value::String(e.to_string()),
            }
        };
        let obj = |pairs: Vec<(&'static str, Value)>| {
            let mut o = tsrs_api::checker::json::obj();
            for (k, v) in pairs {
                o.set(k, v);
            }
            o.build()
        };
        let s = |x: &str| Value::String(x.to_string());
        let names = |v: &Value| match v {
            Value::Array(a) => Value::Array(a.iter().map(|x| get(x, "name")).collect()),
            other => other.clone(),
        };
        emit(
            "flags",
            obj(vec![
                ("Value", Value::Number(tsrs_ast::SymbolFlags::Value.bits() as f64)),
                ("Type", Value::Number(tsrs_ast::SymbolFlags::Type.bits() as f64)),
            ]),
        );
        for n in include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/checker/testdata/go_probe/needles.txt"
        ))
        .lines()
        .filter(|l| !l.is_empty())
        {
            let pos = utf16_pos(MAIN, n);
            let (ty, e1) = res(h.call(
                db,
                "getTypeAtPosition",
                &h.sp(&format!(r#""file":"/p/main.ts","position":{pos}"#)),
            ));
            let (sy, e2) = res(h.call(
                db,
                "getSymbolAtPosition",
                &h.sp(&format!(r#""file":"/p/main.ts","position":{pos}"#)),
            ));
            emit(
                &format!("at:{n}"),
                obj(vec![
                    ("type", ts(&ty)),
                    ("typeFlags", get(&ty, "flags")),
                    ("objectFlags", get(&ty, "objectFlags")),
                    ("sym", get(&sy, "name")),
                    ("symFlags", get(&sy, "flags")),
                    ("kind", get(&get(&sy, "reference"), "kind")),
                    ("e", s(&(e1 + &e2))),
                ]),
            );
        }
        let sym_ref = |needle: &str| {
            json::marshal(&get(&h.symbol_at(db, MAIN_FILE, MAIN, needle), "reference")).unwrap()
        };
        let declared = |needle: &str| {
            h.ok(db, "getDeclaredTypeOfSymbol", &h.sp(&format!(r#""symbol":{}"#, sym_ref(needle))))
        };
        let c = declared("C<T> =");
        let check = h.tid(db, "getCheckTypeOfType", "objectId", &c);
        let (cons, e) = res(h.call(
            db,
            "getConstraintOfTypeParameter",
            &h.sp(&format!(r#""objectId":{}"#, num(&check, "id"))),
        ));
        emit("C.check", obj(vec![("str", ts(&check)), ("flags", get(&check, "flags"))]));
        emit(
            "C.constraint",
            obj(vec![
                ("str", ts(&cons)),
                ("flags", get(&cons, "flags")),
                ("sameAsCheck", Value::Bool(get(&cons, "id") == get(&check, "id"))),
                (
                    "sameSymbolAsCheck",
                    Value::Bool(
                        get(&get(&cons, "symbol"), "id") == get(&get(&check, "symbol"), "id"),
                    ),
                ),
                ("e", s(&e)),
            ]),
        );
        if cons != Value::Null {
            let cons2 = h.tid(db, "getConstraintOfTypeParameter", "objectId", &cons);
            emit("C.constraint.constraint", ts(&cons2));
        }
        let ia = declared("IA<T, K");
        let k = h.tid(db, "getIndexTypeOfType", "objectId", &ia);
        emit("IA.K.constraint", ts(&h.tid(db, "getConstraintOfTypeParameter", "objectId", &k)));
        let dog = declared("Dog extends");
        let props = h.tid(db, "getPropertiesOfType", "type", &dog);
        emit("Dog.props", names(&props));
        let legs = arr(&props)[0].clone();
        emit("legs.ref.kind", get(&get(&legs, "reference"), "kind"));
        let (par, e) = res(h.call(
            db,
            "getParentOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, json::marshal(&get(&legs, "reference")).unwrap()),
        ));
        emit(
            "legs.parent",
            obj(vec![
                ("name", get(&par, "name")),
                ("kind", get(&get(&par, "reference"), "kind")),
                ("e", s(&e)),
            ]),
        );
        let (mem, e) = res(h.call(
            db,
            "getMembersOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, sym_ref("Dog extends")),
        ));
        emit("Dog.members", obj(vec![("names", names(&mem)), ("e", s(&e))]));
        let module = h.ok(db, "getSymbolOfSourceFile", &h.sp(r#""file":"/p/main.ts""#));
        let module_ref = json::marshal(&get(&module, "reference")).unwrap();
        let (exp, e) =
            res(h.call(db, "getExportsOfSymbol", &format!(r#"{{"symbol":{module_ref}}}"#)));
        emit("main.exportsOfSymbol", obj(vec![("names", names(&exp)), ("e", s(&e))]));
        let (expm, e) =
            res(h.call(db, "getExportsOfModule", &h.sp(&format!(r#""symbol":{module_ref}"#))));
        emit("main.exportsOfModule", obj(vec![("names", names(&expm)), ("e", s(&e))]));
        let scope = h.ok(
            db,
            "getSymbolsInScope",
            &h.sp(&format!(
                r#""file":"/p/main.ts","position":{},"meaning":{}"#,
                utf16_pos(MAIN, "box.value"),
                tsrs_ast::SymbolFlags::Value.bits()
            )),
        );
        for sym in arr(&scope) {
            if get(sym, "name") == s("box") {
                let r = json::marshal(&get(sym, "reference")).unwrap();
                let (es, e) =
                    res(h.call(db, "getExportSymbolOfSymbol", &format!(r#"{{"symbol":{r}}}"#)));
                emit(
                    "box.local.exportSymbol",
                    obj(vec![
                        ("name", get(&es, "name")),
                        ("localFlags", get(sym, "flags")),
                        ("localKind", get(&get(sym, "reference"), "kind")),
                        ("exportFlags", get(&es, "flags")),
                        ("e", s(&e)),
                    ]),
                );
                let (es2, e) = res(h.call(
                    db,
                    "getExportSymbolOfSymbolForChecker",
                    &h.sp(&format!(r#""symbol":{r}"#)),
                ));
                emit(
                    "box.local.exportSymbolForChecker",
                    obj(vec![
                        ("name", get(&es2, "name")),
                        ("flags", get(&es2, "flags")),
                        ("e", s(&e)),
                    ]),
                );
            }
        }
        let value = tsrs_ast::SymbolFlags::Value.bits();
        let ty = tsrs_ast::SymbolFlags::Type.bits();
        for (name, meaning) in
            [("Array", ty), ("box", value), ("Promise", value), ("Animal", value)]
        {
            for (label, extra) in [
                ("noloc", String::new()),
                (
                    "loc",
                    format!(r#","file":"/p/main.ts","position":{}"#, utf16_pos(MAIN, "r = over")),
                ),
            ] {
                let (r, e) = res(h.call(
                    db,
                    "resolveName",
                    &h.sp(&format!(r#""name":"{name}","meaning":{meaning}{extra}"#)),
                ));
                emit(
                    &format!("resolveName.{label}:{name}"),
                    obj(vec![
                        ("name", get(&r, "name")),
                        ("flags", get(&r, "flags")),
                        ("kind", get(&get(&r, "reference"), "kind")),
                        ("e", s(&e)),
                    ]),
                );
            }
        }
        let boxt = h.type_at(db, MAIN_FILE, MAIN, "box:");
        let id = num(&boxt, "id");
        let (_, e) = res(h.call(
            db,
            "getTypeArguments",
            &format!(r#"{{"snapshot":{},"project":999999,"type":{id}}}"#, h.handle),
        ));
        emit("err.unknownProject", s(&e));
        let qproj = h
            .snapshot
            .project_collection
            .get_project(&tsrs_project::ID("/q/tsconfig.json".to_string()))
            .unwrap()
            .handle()
            .0;
        let (r, e) = res(h.call(
            db,
            "getTypeArguments",
            &format!(r#"{{"snapshot":{},"project":{qproj},"type":{id}}}"#, h.handle),
        ));
        // Project handles are process-wide counters: name the q project instead of its number.
        let e = e.replace(&format!("project {qproj})"), "project <q>)");
        emit("err.foreignProjectType", obj(vec![("r", r), ("e", s(&e))]));
        let (_, e) = res(h.call(db, "getTypeArguments", &h.sp(r#""type":999999"#)));
        emit("err.unknownType", s(&e));
        let (_, e) = res(h.call(
            db,
            "getTypeArguments",
            &format!(r#"{{"snapshot":{},"project":{},"type":{id}}}"#, h.handle + 1000, h.project.0),
        ));
        emit("err.unknownSnapshot", s(&e));
        let (_, e) = res(h.call(db, "getTypeArguments", &h.sp(r#""type":"x""#)));
        emit("err.badType", s(&e));
        let array = h.ok(db, "resolveName", &h.sp(&format!(r#""name":"Array","meaning":{ty}"#)));
        let aref = json::marshal(&get(&array, "reference")).unwrap();
        let forged = aref.replace(
            &format!(r#""snapshot":{}"#, h.handle),
            &format!(r#""snapshot":{}"#, h.handle + 1),
        );
        let (_, e) = res(h.call(db, "getTypeOfSymbol", &h.sp(&format!(r#""symbol":{forged}"#))));
        emit("err.forgedSnapshotRef", s(&e));
        let (qt, e) = res(h.call(
            db,
            "getTypeOfSymbol",
            &format!(r#"{{"snapshot":{},"project":{qproj},"symbol":{aref}}}"#, h.handle),
        ));
        let qts = if qt == Value::Null {
            Value::Null
        } else {
            h.ok(
                db,
                "typeToString",
                &format!(
                    r#"{{"snapshot":{},"project":{qproj},"type":{}}}"#,
                    h.handle,
                    num(&qt, "id")
                ),
            )
        };
        emit("crossProject.snapshotSymbol", obj(vec![("type", qts), ("e", s(&e))]));
        let (_, e) = res(h.call(db, "getParentOfSymbol", r#"{"symbol":{"kind":0,"id":1}}"#));
        emit("err.fileRefNoDescriptor", s(&e));
        h.registry.release();
        let (_, e2) = res(h.call(db, "getTypeArguments", &h.sp(&format!(r#""type":{id}"#))));
        emit("err.afterRelease", obj(vec![("release", s("")), ("e", s(&e2))]));
        let (_, e) = res(h.call(
            db,
            "getParentOfSymbol",
            &format!(r#"{{"symbol":{}}}"#, json::marshal(&get(&legs, "reference")).unwrap()),
        ));
        emit("afterRelease.fileOwnedParent", s(&e));
        drop(emit);
        lines
    })
}

// Upstream 6cefc2e81 (microsoft/TypeScript#65740): a union's denormalized origin (`origin` and `getOriginOfType`)
// and a unique symbol type's escaped name, as probed from the Go server at that commit.
#[test]
fn union_origin_and_unique_symbol_escaped_name() {
    tsrs_compiler::with_session(|db| {
        const INDEX: &str = r#"
export type Size = "small" | "medium" | "large";
export declare const orNull: Size | null;
export declare const plain: string | number;
export declare const __key: unique symbol;
"#;
        let h = TestHost::new(
            db,
            &[
                ("/p/tsconfig.json", r#"{"compilerOptions":{"strict":true}}"#),
                ("/p/index.ts", INDEX),
            ],
        );
        let file = "/p/index.ts";
        let or_null = h.type_at(db, file, INDEX, "orNull");
        assert_eq!(arr(&h.tid(db, "getTypesOfType", "objectId", &or_null)).len(), 4);
        let origin = h.tid(db, "getOriginOfType", "objectId", &or_null);
        assert_eq!(num(&or_null, "origin"), num(&origin, "id"));
        assert_eq!(h.type_string(db, &origin), "Size | null");
        assert_eq!(arr(&h.tid(db, "getTypesOfType", "objectId", &origin)).len(), 2);
        assert_eq!(field(&origin, "origin"), &Value::Null);
        assert_eq!(h.tid(db, "getOriginOfType", "objectId", &origin), Value::Null);

        let plain = h.type_at(db, file, INDEX, "plain");
        assert_eq!(field(&plain, "origin"), &Value::Null);
        assert_eq!(h.tid(db, "getOriginOfType", "objectId", &plain), Value::Null);

        let key = h.type_at(db, file, INDEX, "__key");
        let symbol_id = num(field(&key, "symbol"), "id");
        assert_eq!(str_of(field(&key, "escapedName")), format!("__@__key@{symbol_id}"));
        let keys: Vec<&str> = match &key {
            Value::Object(o) => o.keys().map(AsRef::as_ref).collect(),
            _ => unreachable!(),
        };
        assert_eq!(keys, ["id", "flags", "escapedName", "symbol"]);
        // Not a union: Go's `AsUnionType` cast panics.
        let err = h
            .call(db, "getOriginOfType", &h.sp(&format!(r#""objectId":{}"#, num(&key, "id"))))
            .unwrap_err();
        assert_eq!(err.kind, CheckerErrorKind::Internal);
        assert_eq!(err.message, "panic: Invalid type cast");
    });
}

// Upstream c4c1873e1 (microsoft/TypeScript#65739): a conditional type's `conditionalRootNode` and
// getRootOfConditionalType, as probed from the Go server at that commit.
#[test]
fn conditional_type_root() {
    tsrs_compiler::with_session(|db| {
        const INDEX: &str = r"
export type IsString<T> = T extends string ? true : false;
export type Unwrap<T> = T extends Promise<infer U> ? U : T;
export type NonDist<T> = [T] extends [string] ? 1 : 2;
export declare const lit: 1;
";
        let h = TestHost::new(
            db,
            &[
                ("/p/tsconfig.json", r#"{"compilerOptions":{"strict":true}}"#),
                ("/p/index.ts", INDEX),
            ],
        );
        let file = "/p/index.ts";
        let declared = |name: &str| {
            let symbol = h.symbol_at(db, file, INDEX, name);
            h.ok(
                db,
                "getDeclaredTypeOfSymbol",
                &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&symbol))),
            )
        };
        let keys = |v: &Value| -> Vec<String> {
            match v {
                Value::Object(o) => o.keys().map(ToString::to_string).collect(),
                _ => unreachable!(),
            }
        };

        let is_string = declared("IsString");
        let check_name = tsrs_astnav::get_touching_property_name(
            h.program().get_source_file(file).unwrap(),
            u32::try_from(INDEX.find("T extends string").unwrap()).unwrap(),
        );
        let conditional = check_name.parent().unwrap().parent().unwrap();
        assert!(tsrs_ast::is_conditional_type_node(conditional));
        assert_eq!(
            str_of(field(&is_string, "conditionalRootNode")),
            h.node_handle(conditional).unwrap()
        );
        assert_eq!(
            keys(&is_string),
            [
                "id",
                "flags",
                "checkType",
                "extendsType",
                "conditionalRootNode",
                "aliasTypeArguments",
                "aliasSymbol"
            ]
        );
        let root = h.tid(db, "getRootOfConditionalType", "objectId", &is_string);
        assert_eq!(
            keys(&root),
            ["checkType", "extendsType", "isDistributive", "outerTypeParameters", "alias"]
        );
        assert_eq!(h.type_string(db, field(&root, "checkType")), "T");
        assert_eq!(h.type_string(db, field(&root, "extendsType")), "string");
        assert_eq!(field(&root, "isDistributive"), &Value::Bool(true));
        let outer = arr(field(&root, "outerTypeParameters"));
        assert_eq!(outer.len(), 1);
        // The type response lists alias type arguments by id.
        assert_eq!(field(&outer[0], "id"), &arr(field(&is_string, "aliasTypeArguments"))[0]);
        let alias = field(&root, "alias");
        assert_eq!(str_of(field(field(alias, "symbol"), "name")), "IsString");
        assert_eq!(num(&arr(field(alias, "typeArguments"))[0], "id"), num(&outer[0], "id"));

        let unwrap = h.tid(db, "getRootOfConditionalType", "objectId", &declared("Unwrap"));
        let infer = arr(field(&unwrap, "inferTypeParameters"));
        assert_eq!(infer.iter().map(|t| h.type_string(db, t)).collect::<Vec<_>>(), ["U"]);
        assert_eq!(h.type_string(db, field(&unwrap, "extendsType")), "Promise<U>");
        assert_eq!(field(&unwrap, "isDistributive"), &Value::Bool(true));

        let non_dist = h.tid(db, "getRootOfConditionalType", "objectId", &declared("NonDist"));
        assert_eq!(field(&non_dist, "isDistributive"), &Value::Bool(false));
        assert_eq!(h.type_string(db, field(&non_dist, "checkType")), "[T]");
        assert_eq!(h.type_string(db, field(&non_dist, "extendsType")), "[string]");

        let lit = h.type_at(db, file, INDEX, "lit");
        assert_eq!(field(&lit, "conditionalRootNode"), &Value::Null);
        let err = h
            .call(
                db,
                "getRootOfConditionalType",
                &h.sp(&format!(r#""objectId":{}"#, num(&lit, "id"))),
            )
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("api: client error: type {} is not conditional", num(&lit, "id"))
        );
    });
}

fn regular_of<'db>(db: tsrs_compiler::ProgramDb<'db>, h: &TestHost<'db>, t: &Value) -> Value {
    h.tid(db, "getRegularTypeOfType", "objectId", t)
}

#[test]
fn well_known_singletons_identify_checker_results() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let wk = h.ok(db, "getWellKnownSymbols", &h.sp(""));
        let args = h.symbol_at(db, "/p/other.ts", OTHER, "arguments");
        assert_eq!(
            num(field(&args, "reference"), "kind"),
            1,
            "arguments is a checker (transient) symbol"
        );
        assert_eq!(num(field(&args, "reference"), "id"), num(&wk, "arguments"));
        let sigs = h.ok(db, "getWellKnownSignatures", &h.sp(""));
        let call = {
            let sf = h.program().get_source_file("/p/other.ts").unwrap();
            let pos = u32::try_from(OTHER.find("notFn()").unwrap())
                .expect("test source fits in a source position");
            let ident = tsrs_astnav::get_touching_property_name(sf, pos);
            h.node_handle(ident.parent().unwrap()).unwrap()
        };
        let resolved = h.ok(db, "getResolvedSignature", &h.sp(&format!(r#""location":"{call}""#)));
        assert_eq!(
            num(&resolved, "id"),
            num(&sigs, "unknown"),
            "an uncallable call resolves to the unknown signature"
        );
    });
}

/// getImportAdderEdits: pinned Go clones the auto-import snapshot (one snapshot id) before it looks at the
/// actions, so client errors for unknown kinds, null actions and missing symbols happen after the clone;
/// decode errors happen before the handler and clone nothing. Every clone must be released again.
#[test]
fn import_adder_client_errors_follow_go_ordering_and_release_the_clone() {
    tsrs_compiler::with_session(|db| {
        let h = fixture(db);
        let helper = h.symbol_at(db, "/p/other.ts", OTHER, "helper");
        let r = TestHost::symbol_ref(&helper);
        let cases: [(&str, String, Option<&str>); 6] = [
        (
            "bogus kind",
            r#"[{"kind":"bogus"}]"#.to_string(),
            Some(r#"api: client error: unknown import adder action kind "bogus""#),
        ),
        (
            "null action",
            "[null]".to_string(),
            Some(r#"api: client error: unknown import adder action kind """#),
        ),
        (
            "null symbol",
            r#"[{"kind":"importSymbol","symbol":null}]"#.to_string(),
            Some("api: client error: import adder action 0 missing symbol"),
        ),
        (
            "valid then bogus",
            format!(r#"[{{"kind":"importSymbol","symbol":{r}}},{{"kind":"bogus"}}]"#),
            Some(r#"api: client error: unknown import adder action kind "bogus""#),
        ),
        ("valid", format!(r#"[{{"kind":"importSymbol","symbol":{r}}}]"#), None),
        (
            "decode error",
            r#"[{"kind":"importSymbol","symbol":{"kind":0,"id":1},"isValidTypeOnlyUseSite":"x"}]"#
                .to_string(),
            None,
        ),
    ];
        for (label, actions, expected) in cases {
            let before = h.clones.lock().unwrap().len();
            let result = h.call(
                db,
                "getImportAdderEdits",
                &h.sp(&format!(r#""file":"{MAIN_FILE}","actions":{actions}"#)),
            );
            let cloned = h.clones.lock().unwrap().len() - before;
            match (label, expected) {
                ("decode error", _) => {
                    assert_eq!(result.unwrap_err().kind, CheckerErrorKind::InvalidRequest);
                    assert_eq!(cloned, 0, "decode errors happen before the handler: no snapshot");
                }
                (_, Some(message)) => {
                    assert_eq!(result.unwrap_err().to_string(), message, "{label}");
                    assert_eq!(cloned, 1, "{label}: Go clones the auto-import snapshot first");
                }
                (_, None) => {
                    assert!(result.is_ok(), "{label}");
                    assert_eq!(cloned, 1);
                }
            }
        }
        // Every clone was dereferenced exactly once by the handler: one more deref underflows (Snapshot::deref
        // panics below zero), which would not happen if the handler had leaked its reference.
        for (i, s) in h.clones.lock().unwrap().drain(..).enumerate() {
            let underflow =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.deref())).is_err();
            assert!(underflow, "auto-import snapshot {i} was not released by the handler");
        }
    });
}

// tsrs keeps memo bits in ObjectFlags above Go's last flag (1 << 29): `isWeakType` and `shouldNormalizeIntersection`
// answers (tsrs_checker types.rs). Go's TypeResponse.objectFlags is `uint32(t.ObjectFlags())` (proto.go:1261), so the
// API reports only Go's bits: a weak type's flags read the same before and after a relation computed its memo.
#[test]
fn object_flags_leave_out_tsrs_memo_bits() {
    tsrs_compiler::with_session(|db| {
        const MAIN: &str = "export interface Opts { a?: number; b?: string }\nexport interface Other { c: number }\nexport declare const opts: Opts;\nexport declare const other: Other;\n";
        let h = TestHost::new(db, &[("/p/tsconfig.json", TSCONFIG), ("/p/main.ts", MAIN)]);
        let opts = h.type_at(db, MAIN_FILE, MAIN, "opts:");
        let other = h.type_at(db, MAIN_FILE, MAIN, "other:");
        let before = num(&opts, "objectFlags");
        // `Other` shares no property with the weak `Opts`: the relation asks isWeakType(Opts) and memoizes the answer.
        let assignable = h.ok(
            db,
            "isTypeAssignableTo",
            &h.sp(&format!(r#""source":{},"target":{}"#, num(&other, "id"), num(&opts, "id"))),
        );
        assert_eq!(assignable, Value::Bool(false));
        let after = num(&h.type_at(db, MAIN_FILE, MAIN, "opts:"), "objectFlags");
        assert_eq!(
            after & !(u64::from(tsrs_checker::ObjectFlags::MembersResolved.bits())),
            before & !(u64::from(tsrs_checker::ObjectFlags::MembersResolved.bits()))
        );
        assert_eq!(after >> 30, 0, "objectFlags {after:#x} has bits Go does not define");
    });
}

/// A file in two projects, asked about through the one that isn't its default project: the auto-import
/// retry prepares the default project, so the completion still needs auto imports. Go returns that
/// error unwrapped (session.go handleGetCompletionsAtPosition), not as a client error.
#[test]
fn completions_needing_auto_imports_return_the_bare_error() {
    tsrs_compiler::with_session(|db| {
        let shared = "declare const g: num\n";
        let h = TestHost::with_configs(
            db,
            &[
                (
                    "/p/proj/tsconfig.json",
                    r#"{ "compilerOptions": { "strict": true }, "include": ["*.ts", "../shared.d.ts"] }"#,
                ),
                ("/p/proj/a.ts", "export const helperValue = 1;\n"),
                (
                    "/p/tsconfig.json",
                    r#"{ "compilerOptions": { "strict": true }, "files": ["shared.d.ts"] }"#,
                ),
                ("/p/shared.d.ts", shared),
            ],
            &["/p/proj/tsconfig.json", "/p/tsconfig.json"],
        );
        let at = utf16_pos(shared, "num") + 3;
        let err = h
            .call(
                db,
                "getCompletionsAtPosition",
                &h.sp(&format!(r#""file":"/p/shared.d.ts","position":{at}"#)),
            )
            .unwrap_err();
        assert_eq!(err.to_string(), "completion list needs auto imports");
        assert_eq!(err.kind, CheckerErrorKind::Internal);
        for s in h.clones.lock().unwrap().drain(..) {
            let underflow =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.deref())).is_err();
            assert!(underflow, "the auto-import snapshot was not released by the handler");
        }
    });
}

/// Not in Go. A UTF-16 offset between the two halves of a surrogate pair maps to a byte inside the character;
/// completions there resolve like the character's start instead of panicking while slicing the text (Go slices the
/// bytes inside the character).
#[test]
fn completions_at_a_client_offset_inside_a_character() {
    tsrs_compiler::with_session(|db| {
        let text = "/** \u{1F600} x */\nconst a = 1;\n";
        let h = TestHost::new(db, &[("/p/tsconfig.json", TSCONFIG), ("/p/main.ts", text)]);
        let at = utf16_pos(text, "\u{1F600}") + 1;
        h.ok(
            db,
            "getCompletionsAtPosition",
            &h.sp(&format!(r#""file":"/p/main.ts","position":{at},"includeSymbol":false"#)),
        );
    });
}

/// The allocation-free matcher agrees with building the descriptor and comparing, for the descriptor itself
/// and for every member changed, retyped, removed, added or reordered.
#[test]
fn source_file_descriptor_matches_agrees_with_comparison() {
    tsrs_compiler::with_session(|db| {
        let host = fixture(db);
        let program = host.program();
        let main = program.get_source_file_by_path(&Path::new(MAIN_FILE)).unwrap();
        let other = program.get_source_file_by_path(&Path::new("/p/other.ts")).unwrap();
        let Value::Object(members) = tsrs_api::sourcefiles::source_file_descriptor(main) else {
            panic!("descriptor is an object")
        };
        let with = |f: &dyn Fn(&mut JsonMap)| {
            let mut m = members.clone();
            f(&mut m);
            Value::Object(m)
        };
        let mut variants =
            vec![Value::Object(members.clone()), Value::Null, Value::String("x".into())];
        variants.push(with(&|m| m.reverse()));
        variants.push(with(&|m| {
            m.insert("extra", Value::Null);
        }));
        for (key, value) in &members {
            variants.push(with(&|m| {
                m.shift_remove(key);
            }));
            variants.push(with(&|m| {
                m.insert(key.to_string(), Value::Bool(true));
            }));
            let changed: Vec<Value> = match value {
                Value::String(s) => vec![
                    Value::String(format!("{s}0")),
                    Value::String(format!("0{s}")),
                    Value::String(format!("+{s}")),
                    Value::String(String::new()),
                    Value::Number(s.parse().unwrap_or(1.0)),
                ],
                Value::Number(n) => vec![Value::Number(n + 1.0), Value::String(n.to_string())],
                other => vec![other.clone(), Value::Null],
            };
            for c in changed {
                variants.push(with(&|m| {
                    m.insert(key.to_string(), c.clone());
                }));
            }
        }
        for file in [main, other] {
            let built = tsrs_api::sourcefiles::source_file_descriptor(file);
            for v in &variants {
                assert_eq!(
                    tsrs_api::sourcefiles::source_file_descriptor_matches(file, v),
                    built == *v,
                    "{}",
                    json::marshal(v).unwrap()
                );
            }
        }
        assert!(tsrs_api::sourcefiles::source_file_descriptor_matches(main, &variants[0]));
    });
}

#[test]
fn literal_nullable_and_boolean_type_getters() {
    tsrs_compiler::with_session(|db| {
        let h =
            TestHost::new(db, &[("/p/tsconfig.json", "{}"), ("/p/main.ts", "export const x = 1;")]);
        let hello = h.ok(db, "getStringLiteralType", &h.sp(r#""value":"hello""#));
        assert_ne!(num(&hello, "flags") & u64::from(TypeFlags::StringLiteral.bits()), 0);
        assert_eq!(field(&hello, "value"), &Value::String("hello".to_string()));
        // The checker caches literal types: the same value is the same type.
        assert_eq!(
            num(&h.ok(db, "getStringLiteralType", &h.sp(r#""value":"hello""#)), "id"),
            num(&hello, "id")
        );

        // NaN and the infinities travel as Go's literalValueToJSON strings, both ways.
        for (value, expected) in [
            ("42", Value::Number(42.0)),
            ("-1.5", Value::Number(-1.5)),
            (r#""NaN""#, Value::String("NaN".to_string())),
            (r#""+Infinity""#, Value::String("+Infinity".to_string())),
            (r#""-Infinity""#, Value::String("-Infinity".to_string())),
        ] {
            let t = h.ok(db, "getNumberLiteralType", &h.sp(&format!(r#""value":{value}"#)));
            assert_ne!(num(&t, "flags") & u64::from(TypeFlags::NumberLiteral.bits()), 0, "{value}");
            assert_eq!(field(&t, "value"), &expected, "{value}");
        }
        // -0 is the same literal type as 0 (Go map keys compare -0 and 0 equal).
        assert_eq!(
            num(&h.ok(db, "getNumberLiteralType", &h.sp(r#""value":-0"#)), "id"),
            num(&h.ok(db, "getNumberLiteralType", &h.sp(r#""value":0"#)), "id")
        );
        // Other values are Go's invalid requests, formatted with %q for strings and %v otherwise.
        for (params, message) in [
            (r#""value":"Infinity""#, r#"invalid number literal value "Infinity""#),
            (r#""value":"a\nb""#, r#"invalid number literal value "a\nb""#),
            (r#""value":null"#, "invalid number literal value <nil>"),
            ("", "invalid number literal value <nil>"),
            (r#""value":true"#, "invalid number literal value true"),
            (
                r#""value":[1e6,123456,0.0001,1e-5,"x"]"#,
                "invalid number literal value [1e+06 123456 0.0001 1e-05 x]",
            ),
            (r#""value":{"b":-2.5,"a":null}"#, "invalid number literal value map[a:<nil> b:-2.5]"),
            // Exactly between ...2 and ...3: Go's %v takes the even digit.
            (
                r#""value":[1000000000000000.25]"#,
                "invalid number literal value [1.0000000000000002e+15]",
            ),
        ] {
            let err = h.call(db, "getNumberLiteralType", &h.sp(params)).unwrap_err();
            assert_eq!(err.kind, CheckerErrorKind::InvalidRequest, "{params}");
            assert_eq!(err.to_string(), format!("api: invalid request: {message}"), "{params}");
        }

        for (negative, base10, expected) in
            [(false, "123", "123"), (true, "123", "-123"), (false, "", "0")]
        {
            let t = h.ok(
                db,
                "getBigIntLiteralType",
                &h.sp(&format!(r#""negative":{negative},"base10Value":"{base10}""#)),
            );
            assert_ne!(num(&t, "flags") & u64::from(TypeFlags::BigIntLiteral.bits()), 0);
            assert_eq!(field(&t, "value"), &Value::String(expected.to_string()));
            assert_eq!(h.type_string(db, &t), format!("{expected}n"));
        }

        let string = h.ok(db, "getStringType", &h.sp(""));
        let nullable = |flags: TypeFlags| {
            h.ok(
                db,
                "getNullableType",
                &h.sp(&format!(r#""type":{},"flags":{}"#, num(&string, "id"), flags.bits() as i32)),
            )
        };
        assert_eq!(h.type_string(db, &nullable(TypeFlags::Undefined)), "string | undefined");
        assert_eq!(h.type_string(db, &nullable(TypeFlags::Null)), "string | null");
        assert_eq!(
            h.type_string(db, &nullable(TypeFlags::Undefined | TypeFlags::Null)),
            "string | null | undefined"
        );
        // Flags other than Undefined and Null add nothing: the type comes back unchanged.
        assert_eq!(num(&nullable(TypeFlags::None), "id"), num(&string, "id"));
        assert_eq!(num(&nullable(TypeFlags::Number), "id"), num(&string, "id"));

        for (method, value) in [("getFalseType", false), ("getTrueType", true)] {
            let t = h.ok(db, method, &h.sp(""));
            assert_ne!(num(&t, "flags") & u64::from(TypeFlags::BooleanLiteral.bits()), 0);
            assert_eq!(field(&t, "value"), &Value::Bool(value));
            // The regular (not fresh) literal, as Go's regularFalseType / regularTrueType.
            assert_eq!(num(&regular_of(db, &h, &t), "id"), num(&t, "id"));
        }
    });
}

#[test]
fn jsx_private_names_overloads_destructuring_and_ambient_modules() {
    tsrs_compiler::with_session(|db| {
        const JSX: &str = "declare namespace JSX {\n    interface IntrinsicElements { div: {}; span: {}; }\n    interface Element {}\n}\n";
        const VIEW: &str = "export const el = <div />;\n";
        const MAIN: &str = r"export class Cache {
    #bar = 1;
    getBar(): number {
        return this.#bar;
    }
}
export class Other {
    #baz = 2;
}
function f(x: number): number;
function f(x: string): string;
function f(x: number | string): number | string {
    return x;
}
function g(x: number): number { return x; }
interface Point { x: number; y: number; }
declare const point: Point;
let x: number;
({ x } = point);
({ y: { z: x } } = { y: { z: 1 } });
point;
";
        const AMBIENT: &str = "declare module \"foo\" { export const value: number; }\ndeclare module \"bar\" { export const value: string; }\n";
        let h = TestHost::new(
            db,
            &[
                (
                    "/p/tsconfig.json",
                    r#"{"compilerOptions":{"strict":true,"target":"esnext","jsx":"react"},"files":["main.ts","view.tsx","jsx.d.ts","ambient.d.ts"]}"#,
                ),
                ("/p/main.ts", MAIN),
                ("/p/view.tsx", VIEW),
                ("/p/jsx.d.ts", JSX),
                ("/p/ambient.d.ts", AMBIENT),
            ],
        );
        let location = |handle: &str| h.sp(&format!(r#""location":"{handle}""#));

        let div = h.handle_at("/p/view.tsx", VIEW, "div");
        let tags = h.ok(db, "getJsxIntrinsicTagNamesAt", &location(&div));
        assert_eq!(names(&tags), ["div", "span"]);

        // `#bar` in scope inside Cache; `#baz` belongs to Other, so not in scope at Cache.
        let bar = h.handle_at("/p/main.ts", MAIN, "#bar;");
        let this_type = h.type_at(db, "/p/main.ts", MAIN, "this.#bar");
        let prop = h.ok(
            db,
            "getPrivateIdentifierPropertyOfType",
            &h.sp(&format!(
                r##""type":{},"name":"#bar","location":"{bar}""##,
                num(&this_type, "id")
            )),
        );
        let prop_name = str_of(field(&prop, "name"));
        assert!(prop_name.starts_with("__#") && prop_name.ends_with("@#bar"), "{prop_name}");
        let file = h.program().get_source_file("/p/main.ts").unwrap();
        let statements = file.statements().nodes();
        let cache = h.node_handle(statements[0]).unwrap();
        let cache_symbol = h.symbol_at(db, "/p/main.ts", MAIN, "Cache");
        let cache_type = h.ok(
            db,
            "getDeclaredTypeOfSymbol",
            &h.sp(&format!(r#""symbol":{}"#, TestHost::symbol_ref(&cache_symbol))),
        );
        // The lookup starts at the class containing the location: Cache's own declaration is not inside it.
        for (name, at, found) in
            [("#bar", &bar, true), ("#baz", &bar, false), ("#bar", &cache, false)]
        {
            let params = h.sp(&format!(
                r#""type":{},"name":"{name}","location":"{at}""#,
                num(&cache_type, "id")
            ));
            let prop = h.ok(db, "getPrivateIdentifierPropertyOfType", &params);
            assert_eq!(prop != Value::Null, found, "{name} at {at}");
        }

        // Overloads: only the implementation of `f` (statement 4); not `g`, not a non-function node.
        let overloads: Vec<bool> = statements[2..6]
            .iter()
            .map(|s| {
                let handle = h.node_handle(*s).unwrap();
                h.ok(db, "isImplementationOfOverload", &location(&handle)) == Value::Bool(true)
            })
            .collect();
        assert_eq!(overloads, [false, false, true, false]);
        assert_eq!(h.ok(db, "isImplementationOfOverload", &location(&cache)), Value::Bool(false));

        let destructured = h.handle_at("/p/main.ts", MAIN, "x } = point");
        let symbol =
            h.ok(db, "getPropertySymbolOfDestructuringAssignment", &location(&destructured));
        assert_eq!(str_of(field(&symbol, "name")), "x");
        let usage = h.handle_at("/p/main.ts", MAIN, "point;\n");
        assert_eq!(
            h.ok(db, "getPropertySymbolOfDestructuringAssignment", &location(&usage)),
            Value::Null
        );
        // Go panics on a location without a grandparent and on a pattern element whose kind has no text; tsrs
        // answers with the same first line.
        let source_file = h.node_handle(file.as_node()).unwrap();
        for handle in [&source_file, &cache] {
            let err = h
                .call(db, "getPropertySymbolOfDestructuringAssignment", &location(handle))
                .unwrap_err();
            assert_eq!(err.kind, CheckerErrorKind::Internal);
            assert_eq!(
                err.message,
                "panic: runtime error: invalid memory address or nil pointer dereference"
            );
        }
        let nested = node_table(file)
            .into_iter()
            .find(|n| {
                n.kind() == tsrs_ast::Kind::ObjectLiteralExpression
                    && n.parent().is_some_and(|p| p.kind() == tsrs_ast::Kind::PropertyAssignment)
            })
            .unwrap();
        let nested = h.node_handle(nested).unwrap();
        let err = h
            .call(db, "getPropertySymbolOfDestructuringAssignment", &location(&nested))
            .unwrap_err();
        assert_eq!(err.kind, CheckerErrorKind::Internal);
        assert_eq!(err.message, "panic: Unhandled case in Node.Text: KindObjectLiteralExpression");

        let modules = h.ok(db, "getAmbientModules", &h.sp(""));
        assert_eq!(names(&modules), [r#""foo""#, r#""bar""#]);
        let empty =
            TestHost::new(db, &[("/p/tsconfig.json", "{}"), ("/p/main.ts", "export const a = 1;")]);
        assert_eq!(empty.ok(db, "getAmbientModules", &empty.sp("")), Value::Array(Vec::new()));
    });
}

#[test]
fn repeated_requests_leave_the_api_checker_arena_as_it_was() {
    tsrs_compiler::with_session(|db| {
        const MAIN: &str = r"export class Cache {
    #bar = 1;
    getBar(): number {
        return this.#bar;
    }
}
function f(x: number): number;
function f(x: string): string;
function f(x: number | string): number | string {
    return x;
}
";
        const VIEW: &str = "export const el = <div />;\n";
        let h = TestHost::new(
            db,
            &[
                (
                    "/p/tsconfig.json",
                    r#"{"compilerOptions":{"strict":true,"jsx":"react"},"files":["main.ts","view.tsx","jsx.d.ts","ambient.d.ts"]}"#,
                ),
                ("/p/main.ts", MAIN),
                ("/p/view.tsx", VIEW),
                (
                    "/p/jsx.d.ts",
                    "declare namespace JSX {\n    interface IntrinsicElements { div: {}; }\n    interface Element {}\n}\n",
                ),
                ("/p/ambient.d.ts", "declare module \"foo\" { export const value: number; }\n"),
            ],
        );
        let location = |handle: &str| h.sp(&format!(r#""location":"{handle}""#));
        let statements = h.program().get_source_file("/p/main.ts").unwrap().statements().nodes();
        let implementation = h.node_handle(statements[3]).unwrap();
        let bar = h.handle_at("/p/main.ts", MAIN, "#bar;");
        let this_type = h.type_at(db, "/p/main.ts", MAIN, "this.#bar");
        let string = h.ok(db, "getStringType", &h.sp(""));
        // getPropertySymbolOfDestructuringAssignment is left out: like Go, the checker's destructuring check builds a
        // synthetic element access (two nodes and the name) on every call, which Go collects and the arena keeps.
        let requests = [
            (
                "getBigIntLiteralType",
                h.sp(r#""negative":true,"base10Value":"123456789012345678901234567890""#),
            ),
            ("getStringLiteralType", h.sp(r#""value":"a string literal type""#)),
            ("getNumberLiteralType", h.sp(r#""value":1.5"#)),
            (
                "getNullableType",
                h.sp(&format!(
                    r#""type":{},"flags":{}"#,
                    num(&string, "id"),
                    TypeFlags::Null.bits()
                )),
            ),
            ("getTrueType", h.sp("")),
            ("getFalseType", h.sp("")),
            ("getJsxIntrinsicTagNamesAt", location(&h.handle_at("/p/view.tsx", VIEW, "div"))),
            ("isImplementationOfOverload", location(&implementation)),
            (
                "getPrivateIdentifierPropertyOfType",
                h.sp(&format!(
                    r##""type":{},"name":"#bar","location":"{bar}""##,
                    num(&this_type, "id")
                )),
            ),
            ("getAmbientModules", h.sp("")),
        ];
        // The first request may fill caches; a repeat must find everything there. Go keeps nothing from a repeat
        // either: what it allocates per request is collected, while the checker's arena would keep it.
        let first: Vec<Value> =
            requests.iter().map(|(method, params)| h.ok(db, method, params)).collect();
        for ((method, params), first) in requests.iter().zip(&first) {
            let before = h.api_checker_usage();
            for _ in 0..3 {
                assert_eq!(&h.ok(db, method, params), first, "{method}");
            }
            assert_eq!(h.api_checker_usage(), before, "{method} grew the API checker's arena");
        }
        // One new bigint must create a type. Enough new values to cross a
        // batch boundary must grow the arena as well.
        let (bytes, types, _) = h.api_checker_usage();
        h.ok(db, "getBigIntLiteralType", &h.sp(r#""base10Value":"987654321987654321""#));
        assert!(h.api_checker_usage().1 > types);
        for n in 0..64 {
            h.ok(
                db,
                "getBigIntLiteralType",
                &h.sp(&format!(r#""base10Value":"98765432198765{n:04}""#)),
            );
        }
        assert!(h.api_checker_usage().0 > bytes);
    });
}
