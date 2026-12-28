//! Byte-for-byte compatibility of the Rust encoder with the pinned Go encoder (goldens produced by the real
//! `tsc --api` server, see gen/oracle.mjs), plus index-table and decoder checks on the same inputs.

use crate::common;

use common::*;
use std::fmt::Write as _;
use tsrs_api_codec::*;

#[test]
fn encode_source_file_matches_pinned_go_encoder() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, text) in fixtures() {
        let file = parse_like_server(db, &name, &text);
        let (bytes, table) = encode_source_file(file.get()).unwrap();
        let expected = golden(&name);
        if let Some(diff) = first_difference(&expected, &bytes) {
            failures.push(format!("== {name}\n{diff}"));
        }
        assert_eq!(table.len(), dump(&bytes).len() + 1, "{name}: index table covers every record");
        checked += 1;
    }
    eprintln!("checked {checked} fixtures, {} mismatches", failures.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn leased_encoding_and_wire_indices_match_the_pinned_files() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for (name, text) in fixtures() {
        let file = parse_like_server(db, &name, &text);
        let leased = LeasedSource::new(&file);
        let bytes = leased.encode().unwrap();
        let mut expected = golden(&name);
        set_source_file_id(&mut expected, leased.node_id());
        if let Some(diff) = first_difference(&expected, &bytes) {
            panic!("{name}: {diff}");
        }
        let table = build_node_index_table(&file);
        for i in 0..table.len() as u32 {
            assert_eq!(
                leased.node(i).ok().map(OriginalNode::kind),
                table.node(i).map(NodeView::kind),
                "{name}: wire index {i}"
            );
        }
    }
}

#[test]
fn file_index_and_symbols_expire_with_the_graph() {
    let (name, declaration, owner) = {
        let db = &tsrs_ast::FileStorage::new(8192);
        let file = parse_like_server(db, "members.ts", "interface A { z: number; a: string }");
        let view = LeasedSource::new(&file);
        let table = build_node_index_table(&file);
        let declaration = file.statements().nodes()[0];
        let index = table.get_index(tsrs_ast::get_node_id(declaration));
        let node = view.node(index).unwrap();
        let interface = node.symbol().unwrap();
        let symbol = view.symbol(interface.id()).unwrap();
        let members = symbol.members();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].parent().unwrap().id(), symbol.id());
        assert!(members[1].owner().unwrap().same_file(view));
        (
            members[0].name().to_string(),
            symbol.declarations().next().unwrap(),
            std::sync::Arc::downgrade(file.api_version()),
        )
    };
    assert!(owner.upgrade().is_none());
    assert_eq!(name, "z");
    assert!(declaration.ends_with("./fixtures/members.ts"));
}

#[test]
fn live_file_references_follow_declarations_across_graphs() {
    use std::sync::Arc;
    use tsrs_ast::{ApiFileVersion, FileStorage};

    let version = Arc::new(ApiFileVersion::default());
    let source = "interface A { z: number; a: string }";
    let ids = {
        let graph = FileStorage::new(8192);
        let file = parse_like_server(&graph, "members.ts", source);
        file.set_api_version(Arc::clone(&version));
        let members = file.statements().nodes()[0].symbol().unwrap().members().unwrap();
        ["z", "a"].map(|name| file_symbol_id(file, members.lookup(name).unwrap()))
    };

    // This parse reaches the same declarations through a different table order.
    // Only the version and wire IDs remain from the previous graph.
    let graph = FileStorage::new(8192);
    let file = parse_like_server(&graph, "members.ts", source);
    file.set_api_version(version);
    let members = file.statements().nodes()[0].symbol().unwrap().members().unwrap();
    let z = members.lookup("z").unwrap();
    members.delete("z");
    members.set(&graph, "z", z);
    assert_eq!(members.values()[0].name(), "a");
    for (id, name) in ids.into_iter().zip(["z", "a"]) {
        let symbol = members.lookup(name).unwrap();
        assert_eq!(file_symbol_id(file, symbol), id);
        assert_eq!(source_file_symbol(file, id), Some(symbol));
    }
}

#[test]
fn build_node_index_table_matches_encode() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for (name, text) in fixtures() {
        let file = parse_like_server(db, &name, &text);
        let (_, encoded) = encode_source_file(file.get()).unwrap();
        let built = build_node_index_table(file.get());
        assert_eq!(built.len(), encoded.len(), "{name}");
        for i in 0..encoded.len() as u32 {
            assert_eq!(built.node(i), encoded.node(i), "{name}: index {i}");
            if let Some(n) = encoded.node(i) {
                let idx = n.index_in(&encoded);
                assert!(idx != 0 && encoded.node(idx) == Some(n), "{name}: get_index({i}) = {idx}");
                assert_eq!(n.index_in(&built), idx, "{name}: get_index (built)");
            }
        }
    }
}

#[test]
fn header_fields() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse_like_server(db, "basic.ts", "let x = 1;");
    let (mut bytes, _) = encode_source_file(file.get()).unwrap();
    assert_eq!(bytes[3], PROTOCOL_VERSION);
    set_source_file_id(&mut bytes, 0x0102_0304_0506_0708);
    set_source_file_lease(&mut bytes, 42);
    assert_eq!(&bytes[44..52], &0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(&bytes[52..60], &42u64.to_le_bytes());
    let h = file.hash.get();
    assert_eq!(source_file_hash(file.get()), format!("{h:032x}"));
}

#[test]
fn goldens_cover_every_parser_node_kind() {
    use tsrs_api_codec::decoder::kind_from_u32;
    use tsrs_api_codec::format::*;
    let mut seen = std::collections::BTreeSet::new();
    for (name, _) in fixtures() {
        let b = golden(&name);
        let nodes = rd(&b, HEADER_OFFSET_NODES) as usize;
        seen.extend((nodes + NODE_SIZE..b.len()).step_by(NODE_SIZE).map(|i| rd(&b, i)));
    }
    // Kinds no parser output contains: checker-internal, emit-internal and the lexer-only JsxTextAllWhiteSpaces.
    let not_parsed = [
        "SyntheticExpression",
        "SyntaxList",
        "NotEmittedStatement",
        "PartiallyEmittedExpression",
        "SyntheticReferenceExpression",
        "NotEmittedTypeElement",
    ];
    let missing: Vec<String> = (tsrs_ast::Kind::FIRST_NODE as u32..tsrs_ast::Kind::Count as u32)
        .filter(|k| !seen.contains(k))
        .map(|k| format!("{:?}", kind_from_u32(k).unwrap()))
        .filter(|n| !not_parsed.contains(&n.as_str()))
        .collect();
    eprintln!("goldens contain {} distinct kinds", seen.len());
    assert!(missing.is_empty(), "node kinds without a Go-server golden: {missing:?}");
}

#[test]
fn generated_code_is_fresh() {
    let root = crate_dir().join("../..");
    if !root.join("ts-ref/tools/scripts/tsc/ast.json").exists() {
        eprintln!("SKIPPED: ts-ref checkout not present");
        return;
    }
    let status = std::process::Command::new("node")
        .arg(crate_dir().join("gen/gen-codec.ts"))
        .arg("--check")
        .status();
    match status {
        Ok(s) => assert!(s.success(), "run node crates/tsrs_api_codec/gen/gen-codec.ts"),
        Err(_) => eprintln!("SKIPPED: node not available"),
    }
}

#[test]
fn live_index_pins_only_its_source_version() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let other = parse_like_server(db, "same.ts", "let x = 1;");
    let (cached, reopened, weak, expired, id) = {
        let db = &tsrs_ast::FileStorage::new(8192);
        let file = parse_like_server(db, "same.ts", "let x = 1;");
        let weak = std::sync::Arc::downgrade(file.api_version());
        let expired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signal = std::sync::Arc::clone(&expired);
        let (_, table) = encode_source_file(file.get()).unwrap();
        let cached =
            table.cache(move || signal.store(true, std::sync::atomic::Ordering::Release)).unwrap();
        assert!(cached.for_file(other.get()).is_none());
        let handle =
            ParsedNodeHandle { index: 1, source_file_id: tsrs_ast::get_node_id(other.as_node()).0 };
        assert!(handle.resolve(&table).is_none());
        drop(table);
        let reopened = cached.for_file(file.get()).unwrap();
        (cached, reopened, weak, expired, tsrs_ast::get_node_id(file.as_node()))
    };
    assert!(weak.upgrade().is_some());
    assert!(reopened.checked_node(1).unwrap().is(id));
    assert_eq!(reopened.checked_node(0), Err(NodeIndexError::OutOfRange));
    assert_eq!(reopened.checked_node(u32::MAX), Err(NodeIndexError::OutOfRange));
    assert_eq!(reopened.checked_node(2), Err(NodeIndexError::NotNode));
    assert!(!expired.load(std::sync::atomic::Ordering::Acquire));
    drop(reopened);
    assert!(expired.load(std::sync::atomic::Ordering::Acquire));
    assert!(weak.upgrade().is_none());
    assert!(cached.for_file(other.get()).is_none());
}

#[test]
fn borrowed_nodes_follow_the_live_table_across_file_replacement() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let (table, cached, handle, loc, flags, kind, id) = {
        let db = &tsrs_ast::FileStorage::new(8192);
        let file = parse_like_server(db, "changed.ts", "let x = 1;");
        let (_, table) = encode_source_file(file.get()).unwrap();
        let cached = table.cache(|| {}).unwrap();
        let statement = file.statements().nodes()[0];
        let handle = ParsedNodeHandle {
            index: table.get_index(tsrs_ast::get_node_id(statement)),
            source_file_id: tsrs_ast::get_node_id(file.as_node()).0,
        };
        (
            table,
            cached,
            handle,
            statement.loc(),
            statement.flags(),
            statement.kind(),
            tsrs_ast::get_node_id(statement),
        )
    };
    let old = handle.resolve(&table).unwrap();
    let replacement = parse_like_server(db, "changed.ts", "let y = 2;");
    let next = build_node_index_table(replacement.get());
    assert!(next.node(handle.index).is_some());
    assert!(handle.resolve(&next).is_none());
    assert_eq!(old.index_in(&next), 0);
    assert!(cached.for_file(replacement.get()).is_none());
    assert_eq!(old.loc(), loc);
    assert_eq!(old.flags(), flags);
    let root = table.checked_node(1).unwrap();
    let mut visited = 0;
    assert!(root.for_each_child(|child| {
        visited += 1;
        assert_eq!(child, old);
        assert_eq!(child.kind(), kind);
        child.is(id)
    }));
    assert_eq!(visited, 1);
    drop(table);
    assert!(cached.for_file(replacement.get()).is_none());
}

#[test]
fn detaching_a_snapshot_allows_the_live_cache_to_expire() {
    let (detached, handle, weak) = {
        let db = &tsrs_ast::FileStorage::new(8192);
        let file = parse_like_server(db, "detached.ts", "let x = 1;");
        let weak = std::sync::Arc::downgrade(file.api_version());
        let table = build_node_index_table(file.get());
        let handle =
            ParsedNodeHandle { index: 1, source_file_id: tsrs_ast::get_node_id(file.as_node()).0 };
        let detached = table.into_detached();
        (detached, handle, weak)
    };
    assert!(detached.cache(|| {}).is_none());
    assert!(weak.upgrade().is_none());
    assert_eq!(handle.resolve(&detached).unwrap().kind(), tsrs_ast::Kind::SourceFile);
}

#[test]
fn indexed_children_match_the_ordinary_ast_walk() {
    struct Compare {
        table: NodeIndexTable,
        index: u32,
    }
    impl<'db> encoder::SourceVisitor<'db> for Compare {
        fn record(&mut self, node: Option<tsrs_core::P<'db, tsrs_ast::Node<'db>>>) {
            let index = self.index;
            self.index += 1;
            let Some(node) = node else {
                assert!(self.table.node(index).is_none());
                return;
            };
            let view = self.table.checked_node(index).unwrap();
            assert!(view.is(tsrs_ast::get_node_id(node)));
            let mut expected = Vec::new();
            node.for_each_child(&mut |child| {
                expected.push(tsrs_ast::get_node_id(child));
                false
            });
            let mut actual = Vec::new();
            assert!(!view.for_each_child(|child| {
                actual.push(child.id());
                false
            }));
            assert_eq!(actual, expected, "{view:?} at index {index}");
        }
    }
    let db = &tsrs_ast::FileStorage::new(8192);

    let mut inputs = fixtures();
    inputs.push((
        "tags.js".into(),
        "/**\n * @param {string} first\n * @param second {number}\n */\nfunction f(first, second) {}".into(),
    ));
    for (name, text) in inputs {
        let file = parse_like_server(db, &name, &text);
        let (_, encoded) = encode_source_file(file.get()).unwrap();
        for table in [encoded, build_node_index_table(file.get())] {
            let compared = encoder::visit_source(file.get(), Compare { table, index: 0 });
            assert_eq!(compared.index as usize, compared.table.len());
        }
    }
}

#[test]
fn scratch_file_views_outlive_the_parse_storage() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let (table, handle, statement_id, loc, weak) = {
        let db = &tsrs_ast::FileStorage::new(8192);
        let options = tsrs_ast::SourceFileParseOptions {
            file_name: "/scratch.ts".into(),
            path: tsrs_core::tspath::Path::new("/scratch.ts"),
            ..Default::default()
        };
        let file =
            tsrs_parser::parse_source_file(db, options, "let x = 1;", tsrs_core::ScriptKind::TS);
        let weak = std::sync::Arc::downgrade(file.api_version());
        let table = build_node_index_table(file.get()).into_detached();
        assert!(table.cache(|| {}).is_none());
        let statement = file.statements().nodes()[0];
        let handle =
            ParsedNodeHandle { index: 1, source_file_id: tsrs_ast::get_node_id(file.as_node()).0 };
        (table, handle, tsrs_ast::get_node_id(statement), statement.loc(), weak)
    };
    assert!(weak.upgrade().is_none());
    let root = handle.resolve(&table).unwrap();
    let statement = table.checked_node(table.get_index(statement_id)).unwrap();
    assert_eq!(statement.loc(), loc);
    let mut children = Vec::new();
    assert!(!root.for_each_child(|child| {
        children.push(child);
        false
    }));
    assert_eq!(children[0], statement);
    assert_eq!(children[1].kind(), tsrs_ast::Kind::EndOfFile);
    let file = parse_like_server(db, "scratch.ts", "let x = 1;");
    let replacement = build_node_index_table(file.get());
    assert!(handle.resolve(&replacement).is_none());
    assert_eq!(statement.index_in(&replacement), 0);
}

#[test]
fn synthesized_subtree_owns_children_from_other_graphs() {
    let (table, child_id) = {
        let child_db = &tsrs_ast::FileStorage::new(4096);
        let db = &tsrs_ast::FileStorage::new(4096);
        let child = tsrs_ast::NodeFactory::fresh(child_db).new_identifier("x");
        let node = tsrs_ast::NodeFactory::fresh(db).new_parenthesized_expression(child);
        (encode_node(db, node, None).unwrap().1, tsrs_ast::get_node_id(child))
    };
    let root = table.checked_node(1).unwrap();
    assert_eq!(root.kind(), tsrs_ast::Kind::ParenthesizedExpression);
    assert!(root.for_each_child(|child| {
        assert_eq!(child.kind(), tsrs_ast::Kind::Identifier);
        assert_eq!(child.index_in(&table), 2);
        child.is(child_id)
    }));
}

#[test]
fn subtree_indices_cannot_be_reopened_as_source_file_handles() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse_like_server(db, "subtree.ts", "let x = 1;");
    let (_, table) = encode_node(db, file.statements().nodes()[0], Some(file.get())).unwrap();
    let handle =
        ParsedNodeHandle { index: 1, source_file_id: tsrs_ast::get_node_id(file.as_node()).0 };
    assert!(table.node(1).is_some());
    assert!(handle.resolve(&table).is_none());
    assert!(table.cache(|| {}).is_none());
}

#[test]
fn node_handles_round_trip() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse_like_server(db, "basic.ts", "export function foo(a: string) { return a; }");
    let table = build_node_index_table(file.get());
    let file_id = tsrs_ast::get_node_id(file.as_node()).0;
    let mut n = 0;
    for i in 1..table.len() as u32 {
        let Some(node) = table.node(i) else { continue };
        assert_eq!(
            node.handle(&table, file.get()),
            format!("{i}.{}.#{file_id}./fixtures/basic.ts", node.kind() as u32)
        );
        let p = parse_node_handle(&format!("{i}.#{file_id}")).unwrap();
        assert_eq!(p, ParsedNodeHandle { index: i, source_file_id: file_id });
        assert_eq!(p.resolve(&table), Some(node));
        assert_eq!(resolve_node_index(&table, p.index), Some(node));
        n += 1;
    }
    assert!(n > 10);
    assert_eq!(
        parse_node_handle("12.#18446744073709551615"),
        Ok(ParsedNodeHandle { index: 12, source_file_id: u64::MAX })
    );
    // Response handles and handles without a source-file id are not request handles.
    for bad in [
        "",
        "1",
        "1.#0",
        "1.#x",
        "1.1",
        "1.#",
        "1.#18446744073709551616",
        "1.#1.extra",
        "12.80./a/b.c.ts",
        "1.80.#1./a.ts",
    ] {
        assert_eq!(parse_node_handle(bad), Err(NodeHandleError::Invalid), "{bad}");
    }
    for (bad, error) in [
        ("x.#1", r#"strconv.ParseUint: parsing "x": invalid syntax"#),
        (".#1", r#"strconv.ParseUint: parsing "": invalid syntax"#),
        ("-1.#1", r#"strconv.ParseUint: parsing "-1": invalid syntax"#),
        ("+1.#1", r#"strconv.ParseUint: parsing "+1": invalid syntax"#),
        ("4294967296.#1", r#"strconv.ParseUint: parsing "4294967296": value out of range"#),
    ] {
        assert_eq!(parse_node_handle(bad), Err(NodeHandleError::Index(error.to_string())), "{bad}");
    }
    assert_eq!(resolve_node_index(&table, 1_000_000), None);
}

/// `cargo test -p tsrs_api_codec --release --test integration golden_compat -- --ignored --nocapture`
#[test]
#[ignore = "Manual encoding benchmark; run explicitly with --ignored."]
fn bench_encode_large_file() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let text = std::fs::read_to_string(crate_dir().join("tests/fixtures/more_syntax.ts"))
        .unwrap()
        .repeat(400);
    let file = parse_like_server(db, "large.ts", &text);
    let t = std::time::Instant::now();
    let (bytes, table) = encode_source_file(file.get()).unwrap();
    let encode = t.elapsed();
    let t = std::time::Instant::now();
    let built = build_node_index_table(file.get());
    let index = t.elapsed();
    let t = std::time::Instant::now();
    let decoded = decode_source_file(db, &bytes).unwrap();
    let decode = t.elapsed();
    eprintln!(
        "{} bytes text, {} records, encoded {} bytes: encode {encode:?}, index {index:?}, decode {decode:?}",
        text.len(),
        table.len(),
        bytes.len()
    );
    assert_eq!(built.len(), table.len());
    assert_eq!(decoded.root().statements().len(), file.statements.nodes().len());
}

/// Go `NodeIndexTable.GetIndex` on freshly parsed+bound files (no prior node ids from a checker): for nodes
/// encoded at several indices, the index Go returns is decided by its id sort and binary search. Golden from
/// the pinned sources (gen/goprobe.sh).
#[test]
fn get_index_matches_pinned_go() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let expected = std::fs::read_to_string(crate_dir().join("tests/golden/get_index.txt")).unwrap();
    let mut actual = String::new();
    let (mut repeated, mut total) = (0, 0);
    for (name, text) in fixtures() {
        let file = parse_like_server(db, &name, &text);
        let table = build_node_index_table(file.get());
        for i in 0..table.len() as u32 {
            if let Some(n) = table.node(i) {
                let idx = n.index_in(&table);
                assert_eq!(
                    table.node(idx),
                    Some(n),
                    "{name}: get_index({i}) resolves to another node"
                );
                writeln!(actual, "{name} {i} {idx}").unwrap();
                total += 1;
                repeated += (idx != i) as usize;
            }
        }
        // A table rebuilt later for the same live file (ids now fixed) and the encoder's own table agree, so a
        // handle produced from any of them names the same record for the file's lifetime.
        let rebuilt = build_node_index_table(file.get());
        let (_, encoded) = encode_source_file(file.get()).unwrap();
        for i in 0..table.len() as u32 {
            if let Some(n) = table.node(i) {
                assert_eq!(n.index_in(&rebuilt), n.index_in(&table), "{name}: rebuilt table");
                assert_eq!(n.index_in(&encoded), n.index_in(&table), "{name}: encoder table");
            }
        }
    }
    eprintln!("get_index: {total} nodes, {repeated} resolved to another occurrence");
    if let Some(d) = diff_lines(
        &expected.lines().map(String::from).collect::<Vec<_>>(),
        &actual.lines().map(String::from).collect::<Vec<_>>(),
    ) {
        panic!("get_index differs from pinned Go: {d}");
    }
}
