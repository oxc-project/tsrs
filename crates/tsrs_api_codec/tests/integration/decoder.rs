//! Decoder (Go `DecodeNodes`) on bytes from the pinned Go server and from the pinned JavaScript client encoder,
//! checked by re-encoding the decoded tree and comparing structure, and robustness on malformed input.

use crate::common;

use common::*;
use tsrs_api_codec::format::*;
use tsrs_api_codec::*;
use tsrs_ast::*;

fn roundtrip(name: &str, bytes: &[u8], what: &str) -> Result<(), String> {
    let db = &tsrs_ast::FileStorage::new(8192);

    let suffix = if what == "js client" { ".client" } else { "" };
    let go_err = crate_dir().join(format!("tests/golden/reencode/{name}{suffix}.goreencoded.err"));
    if let Ok(go_err) = std::fs::read_to_string(go_err) {
        // The pinned Go decoder fails on this input; the Rust decoder must fail the same way.
        let rust = decode_source_file(db, bytes).err().map(|e| e.to_string());
        return if rust.as_deref() == Some(go_err.trim().trim_start_matches("panic: ")) {
            Ok(())
        } else {
            Err(format!("{name} ({what}): go failed with {go_err:?}, rust {rust:?}"))
        };
    }
    let decoded = decode_source_file(db, bytes)
        .map_err(|e| format!("{name} ({what}): decode failed: {e}"))?;
    let sf = decoded.root();
    assert_eq!(sf.file_name(), format!("/fixtures/{name}"), "{name}");
    assert_eq!(sf.path(), format!("/fixtures/{name}").as_str(), "{name}");
    let original = std::fs::read(crate_dir().join("tests/fixtures").join(name)).unwrap();
    // The JS client's RemoteSourceFile.text drops a leading BOM, so its re-encoding does too.
    let original = if what == "js client" {
        original.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&original).to_vec()
    } else {
        original
    };
    assert_eq!(sf.source_text().as_bytes(), &original[..], "{name}: text");
    let expected_kind = tsrs_core::ensure_script_kind_from_file_name(name);
    assert_eq!(sf.script_kind(), expected_kind, "{name}: scriptKind");
    // Like gen/goprobe: the decoded file is its own source file, so re-encoding maps its (UTF-8) positions back to
    // the wire's UTF-16 offsets.
    let re = decoded.reencode(db).map_err(|e| format!("{name}: re-encode failed: {e}"))?;
    if let Some(d) = diff_lines(&structural(bytes, false), &structural(&re, false)) {
        return Err(format!("{name} ({what}): {d}"));
    }
    Ok(())
}

#[test]
fn decode_go_server_encodings() {
    let mut errors = Vec::new();
    let fixtures = fixtures();
    errors.extend(
        fixtures.iter().filter_map(|(name, _)| roundtrip(name, &golden(name), "go server").err()),
    );
    eprintln!("decoded {} go-server encodings, {} failures", fixtures.len(), errors.len());
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn decode_js_client_encodings() {
    let mut errors = Vec::new();
    let fixtures = fixtures();
    errors.extend(
        fixtures
            .iter()
            .filter_map(|(name, _)| roundtrip(name, &client_golden(name), "js client").err()),
    );
    eprintln!("decoded {} js-client encodings, {} failures", fixtures.len(), errors.len());
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn decoded_tree_shape() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let decoded = decode_source_file(db, &golden("basic.ts")).unwrap();
    let sf = decoded.root();
    let stmts = sf.statements().collect::<Vec<_>>();
    assert_eq!(
        stmts.iter().map(|s| s.kind()).collect::<Vec<_>>(),
        [Kind::ImportDeclaration, Kind::FunctionDeclaration, Kind::ExpressionStatement]
    );
    let f = stmts[1];
    assert_eq!(f.name().unwrap().text(), "foo");
    assert!(stmts[1].modifier_flags().intersects(ModifierFlags::Export));
    assert_eq!(f.type_parameters().len(), 2);
    assert_eq!(f.parameters().len(), 2);
    let import = stmts[0];
    assert_eq!(import.module_specifier().unwrap().text(), "bar");
    assert_eq!(sf.end_of_file_token().kind(), Kind::EndOfFile);
    // basic.ts is ASCII, so the decoded positions are the wire's.
    assert_eq!(
        (stmts[1].pos().source_offset(), stmts[1].end().source_offset()),
        (Some(26), Some(82))
    );
}

#[test]
fn a_source_file_path_must_be_rooted_and_normalized() {
    let (_region, file) = parse_like_server("path.ts", "let a;");
    let (bytes, _) = encode_source_file(file.get()).unwrap();
    // The file name and the path are the same text here; the path is stored last.
    let path = file.path().0.to_string();
    let at = bytes.windows(path.len()).rposition(|window| window == path.as_bytes()).unwrap();
    for (first, expected) in [
        (b'/', None),
        (b'z', Some(format!("invalid source file path {:?}", format!("z{}", &path[1..])))),
    ] {
        let mut bytes = bytes.clone();
        bytes[at] = first;
        assert_eq!(decode_source_file(&bytes).err().map(|error| error.to_string()), expected);
    }
}

/// Encoded positions are UTF-16 offsets into the root source file's text; Go's decoder maps them to UTF-8 byte
/// offsets. A subtree encoding has no text to map through and keeps them.
#[test]
fn decode_maps_source_file_positions_to_utf8() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let text = "const café = \"😀\";\nlet b = 1;\n";
    let file = parse_like_server(db, "unicode.ts", text);
    let parsed = file.statements.nodes()[1];
    let (encoded, _) = encode_source_file(file.get()).unwrap();
    let decoded = decode_source_file(db, &encoded).unwrap();
    let statement = decoded.root().statements().nth(1).unwrap();
    assert_eq!(statement.loc(), parsed.loc());
    assert_eq!(decoded.root().end(), file.as_node().end());

    let (encoded, _) = encode_node(db, parsed, Some(file.get())).unwrap();
    let decoded = decode_nodes(db, &encoded).unwrap();
    let utf16 = |pos: tsrs_core::TextPos| {
        text[..pos.source_offset().unwrap() as usize].encode_utf16().count() as u32
    };
    assert_eq!(
        (decoded.root().pos().source_offset(), decoded.root().end().source_offset()),
        (Some(utf16(parsed.pos())), Some(utf16(parsed.end())))
    );
}

#[test]
fn a_literal_escape_lookalike_and_an_unpaired_surrogate_round_trip_separately() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let text = "\"\u{FDD0}\u{FDE0}\u{FDE0}\"; \"\\uD800\";";
    let file = parse_like_server(db, "unicode.ts", text);
    let (bytes, _) = encode_source_file(file.get()).unwrap();
    let data = rd(&bytes, HEADER_OFFSET_STRING_DATA) as usize;
    let nodes = rd(&bytes, HEADER_OFFSET_NODES) as usize;
    assert_eq!(&bytes[data..data + text.len()], text.as_bytes());
    assert_eq!(rd(&bytes, nodes + NODE_SIZE + NODE_OFFSET_END), text.encode_utf16().count() as u32);
    let decoded = decode_source_file(db, &bytes).unwrap();
    let source = decoded.root();
    let statements = source.statements().collect::<Vec<_>>();
    let first = statements[0].expression().unwrap().text();
    let second = statements[1].expression().unwrap().text();
    assert_ne!(first, second);
    assert_eq!(
        tsrs_core::stringutil::js_string_as_wtf8(first).as_ref(),
        "\u{FDD0}\u{FDE0}\u{FDE0}".as_bytes()
    );
    assert_eq!(tsrs_core::stringutil::js_string_as_wtf8(second).as_ref(), &[0xED, 0xA0, 0x80]);
    assert_eq!(statements[1].loc(), file.statements.nodes()[1].loc());
}

#[test]
fn client_source_with_a_raw_wtf8_surrogate_preserves_the_wire_text_and_positions() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let text = "\"�\"; b;";
    let file = parse_like_server(db, "client.ts", text);
    let (mut bytes, _) = encode_source_file(file.get()).unwrap();
    let data = rd(&bytes, HEADER_OFFSET_STRING_DATA) as usize;
    bytes[data + 1..data + 4].copy_from_slice(&[0xED, 0xA0, 0x80]);
    let decoded = decode_source_file(db, &bytes).unwrap();
    let source = decoded.root();
    assert_eq!(source.utf8_to_utf16(source.source_text().len() as u32), 7);
    let encoded = decoded.reencode(db).unwrap();
    let start = rd(&encoded, HEADER_OFFSET_STRING_DATA) as usize;
    assert_eq!(&encoded[start..start + text.len()], &bytes[data..data + text.len()]);
    let roundtrip = decode_source_file(db, &encoded).unwrap();
    assert_eq!(
        source.statements().nth(1).unwrap().loc(),
        roundtrip.root().statements().nth(1).unwrap().loc()
    );
}

/// Go `TestDecodeSourceFile_SynthesizedRanges`: positions with the sign bit set decode as synthesized ranges.
#[test]
fn decode_synthesized_ranges() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse_like_server(db, "test.ts", "foo();");
    let (mut buf, _) = encode_source_file(file.get()).unwrap();
    let nodes_offset =
        u32::from_le_bytes(buf[HEADER_OFFSET_NODES..HEADER_OFFSET_NODES + 4].try_into().unwrap())
            as usize;
    let mut offset = nodes_offset + NODE_SIZE;
    while offset < buf.len() {
        put_u32(&mut buf, offset + NODE_OFFSET_POS, u32::MAX);
        put_u32(&mut buf, offset + NODE_OFFSET_END, u32::MAX);
        offset += NODE_SIZE;
    }
    let decoded = decode_source_file(db, &buf).unwrap();
    let sf = decoded.root();

    let synthesized = tsrs_core::TextRange::synthetic();
    assert_eq!(decoded.root().loc(), synthesized);
    assert_eq!(sf.statements_loc(), synthesized);
    assert_eq!(sf.statements().next().unwrap().loc(), synthesized);
    assert_eq!(sf.end_of_file_token().loc(), synthesized);
}

#[test]
fn decode_source_phase_import() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse_like_server(db, "source-phase.ts", "import source a from \"./a.wasm\";");
    let (encoded, _) = encode_source_file(file.get()).unwrap();
    let decoded = decode_source_file(db, &encoded).unwrap();
    let clause = decoded.root().statements().next().unwrap().import_clause().unwrap();
    assert_eq!(clause.phase_modifier(), Kind::SourceKeyword);
    assert_eq!(clause.name().unwrap().text(), "a");
}

#[test]
fn decode_non_source_file_node() {
    let db = &tsrs_ast::FileStorage::new(8192);

    // A subtree encoding (Go EncodeNode / client encodeNode): the root keeps its own kind.
    let file = parse_like_server(db, "x.ts", "type T = { a: string; b?: number[] } | `x${1}`;");
    let alias = file.statements.nodes()[0];
    let ty = alias.as_type_alias_declaration().type_().unwrap();
    let (bytes, table) = encode_node(db, ty, Some(file.get())).unwrap();
    assert_eq!(&bytes[4..24], &[0u8; 20], "non-SourceFile encodings have no hash or parse options");
    assert!(table.node(1).unwrap().is(tsrs_ast::get_node_id(ty)));
    let decoded = decode_nodes(db, &bytes).unwrap();
    assert_eq!(decoded.root().kind(), Kind::UnionType);
    let re = decoded.reencode(db).unwrap();
    assert_eq!(structural(&bytes, true), structural(&re, true));
    assert!(decode_source_file(db, &bytes).is_err());
}

/// Go `TestDecodeNodes_JSDocParameterTag`: a `@param` tag with the type first and one with the name first encode
/// their children in member order, so each decodes with its name and type expression in the right properties.
#[test]
fn decode_nodes_jsdoc_parameter_tag() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse_like_server(
        db,
        "test.ts",
        "/**\n * @param {string} a\n * @param b {number}\n */\nfunction f(a, b) {}",
    );
    let tags =
        file.statements.nodes()[0].jsdoc(Some(file.get()))[0].as_jsdoc().tags.unwrap().nodes();
    assert_eq!(tags.len(), 2);

    for (i, &tag) in tags.iter().enumerate() {
        let (bytes, _) = encode_node(db, tag, Some(file.get())).unwrap();
        let decoded = decode_nodes(db, &bytes).unwrap();

        let original = tag.as_jsdoc_parameter_or_property_tag();
        let param = decoded.root();
        assert_eq!(param.is_name_first(), i == 1);
        assert_eq!(param.tag_name().text(), "param");
        assert_eq!(param.name().unwrap().text(), original.name().text());
        let type_expression = param.type_expression().unwrap();
        assert_eq!(type_expression.kind(), Kind::JSDocTypeExpression);
        assert_eq!(
            type_expression.type_node().unwrap().kind(),
            original.type_expression.unwrap().type_node().unwrap().kind()
        );
    }
}

/// Go `TestDecodeNodes_RawNodeLists`: a `SyntaxList` or `JSDocTypeLiteral` with zero, one or two children decodes
/// with every child in order and re-encodes to the same bytes.
#[test]
fn decode_nodes_raw_node_lists() {
    const NAMES: [&str; 2] = ["a", "b"];
    let db = &tsrs_ast::FileStorage::new(8192);

    let region = tsrs_core::arena::Region::new(1 << 12);
    let _scope = region.enter();
    let f = NodeFactory::fresh(db);
    for kind in [Kind::SyntaxList, Kind::JSDocTypeLiteral] {
        for count in 0..=NAMES.len() {
            let children: Vec<_> = NAMES[..count]
                .iter()
                .map(|&text| {
                    let name = f.new_identifier(text);
                    if kind == Kind::JSDocTypeLiteral {
                        let tag_name = f.new_identifier("property");
                        let kind = Kind::JSDocPropertyTag;
                        f.new_jsdoc_parameter_or_property_tag(
                            kind, tag_name, name, false, None, true, None,
                        )
                    } else {
                        name
                    }
                })
                .collect();
            let children = tsrs_core::alloc_slice(db, &children);
            let node = if kind == Kind::SyntaxList {
                f.new_syntax_list(children)
            } else {
                f.new_jsdoc_type_literal(children, true)
            };
            let (buf, _) = encode_node(db, node, None).unwrap();
            let decoded = decode_nodes(db, &buf).unwrap();
            let root = decoded.root();
            let texts: Vec<&str> = if kind == Kind::SyntaxList {
                root.syntax_list_children().map(DecodedView::text).collect()
            } else {
                assert!(root.is_array_type());
                root.jsdoc_property_tags().map(|child| child.name().unwrap().text()).collect()
            };
            assert_eq!(texts, NAMES[..count], "{kind:?} with {count} children");
            let reencoded = decoded.reencode(db).unwrap();
            assert_eq!(reencoded, buf, "{kind:?} with {count} children");
        }
    }
}

#[test]
fn decode_rejects_malformed_input_without_panicking() {
    let db = &tsrs_ast::FileStorage::new(8192);

    assert!(matches!(decode_nodes(db, &[]), Err(DecodeError::TooShort(0))));
    let good = golden("complex.ts");
    let mut bad_version = good.clone();
    bad_version[3] = 8;
    assert!(matches!(decode_nodes(db, &bad_version), Err(DecodeError::UnsupportedVersion(8))));
    let mut bad_offsets = good;
    bad_offsets[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(decode_nodes(db, &bad_offsets), Err(DecodeError::InvalidHeader(_))));

    // Every truncation and a deterministic set of byte/word corruptions: the decoder must return (Ok or Err),
    // never panic or loop.
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut cases = 0;
    let mut errors = 0;
    for name in
        ["basic.ts", "complex.ts", "jsx_component.tsx", "jsdoc_checked.js", "unicode_text.ts"]
    {
        let good = golden(name);
        let mut inputs: Vec<Vec<u8>> =
            (0..good.len()).step_by(7).map(|n| good[..n].to_vec()).collect();
        inputs.extend(
            std::iter::repeat_with(|| {
                let mut b = good.clone();
                let at = (next() as usize) % b.len();
                if next() % 2 == 0 {
                    b[at] ^= 1 << (next() % 8);
                } else {
                    let at = at & !3;
                    if at + 4 <= b.len() {
                        let v = [0u32, 1, 2, u32::MAX, 0x7fff_ffff, (next() % 4096) as u32]
                            [(next() % 6) as usize];
                        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
                    }
                }
                b
            })
            .take(1500),
        );
        for input in inputs {
            cases += 1;
            let r = std::panic::catch_unwind(|| {
                decode_nodes(&tsrs_ast::FileStorage::new(8192), &input).map(|d| d.root().kind())
            });
            match r {
                Ok(Ok(_)) => {}
                Ok(Err(_)) => errors += 1,
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
    }
    eprintln!("malformed inputs: {cases} cases, {errors} rejected, none panicked");
    assert!(errors > cases / 10);
}

fn put_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// Go `TestDecodeNodesRejectsInvalidStringOffsets`: an offset pair that is reversed or ends past the string data
/// section (not just past the buffer) is rejected.
#[test]
fn decode_nodes_rejects_invalid_string_offsets() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let region = tsrs_core::arena::Region::new(1 << 12);
    let _scope = region.enter();
    let factory = NodeFactory::fresh(db);
    for (name, start, end) in [
        ("reversed", 1, 0),
        ("past string data", 0, 2),
        ("past buffer", 0, u32::MAX),
        ("start past buffer", u32::MAX, u32::MAX),
    ] {
        let (mut buf, _) = encode_node(db, factory.new_identifier("x"), None).unwrap();
        let offset = rd(&buf, HEADER_OFFSET_STRING_OFFSETS) as usize;
        put_u32(&mut buf, offset, start);
        put_u32(&mut buf, offset + 4, end);

        let err = decode_nodes(db, &buf).err().map_or_default(|e| e.to_string());
        assert!(err.contains("invalid string offsets"), "{name}: {err:?}");
    }
}

/// Go `TestDecodeNodesRejectsInvalidStringIndices`: every string a node reads (the node data's index, or each
/// string field of its extended data) is checked against the string offsets section.
#[test]
fn decode_nodes_rejects_invalid_string_indices() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let source_file = parse_like_server(db, "test.ts", "");
    let source_file = source_file.get();
    let region = tsrs_core::arena::Region::new(1 << 12);
    let _scope = region.enter();
    let f = NodeFactory::fresh(db);
    let tests = [
        ("identifier", f.new_identifier("x"), 1),
        ("string literal", f.new_string_literal("x", TokenFlags::None), 1),
        ("numeric literal", f.new_numeric_literal("1", TokenFlags::None), 1),
        ("bigint literal", f.new_big_int_literal("1n", TokenFlags::None), 1),
        ("regexp literal", f.new_regular_expression_literal("/x/", TokenFlags::None), 1),
        ("template literal", f.new_no_substitution_template_literal("x", TokenFlags::None), 1),
        ("template head", f.new_template_head("x", "x", TokenFlags::None), 2),
        ("template middle", f.new_template_middle("x", "x", TokenFlags::None), 2),
        ("template tail", f.new_template_tail("x", "x", TokenFlags::None), 2),
        ("source file", source_file.as_node(), 3),
    ];
    for (name, node, strings) in tests {
        for i in 0..strings {
            let (mut buf, _) = encode_node(db, node, Some(source_file)).unwrap();
            let nodes = rd(&buf, HEADER_OFFSET_NODES) as usize;
            let data_offset = nodes + NODE_SIZE + NODE_OFFSET_DATA;
            let data = rd(&buf, data_offset);
            if data & NODE_DATA_TYPE_MASK == NODE_DATA_TYPE_STRING {
                put_u32(&mut buf, data_offset, data | NODE_DATA_STRING_INDEX_MASK);
            } else {
                let ext_offset = (rd(&buf, HEADER_OFFSET_EXTENDED_DATA)
                    + (data & NODE_DATA_STRING_INDEX_MASK))
                    as usize;
                put_u32(&mut buf, ext_offset + i * 4, u32::MAX);
            }

            let err = decode_nodes(db, &buf).err().map_or_default(|e| e.to_string());
            assert!(err.contains("invalid string index"), "{name} string {i}: {err:?}");
        }
    }
}

/// Go `DecodeNodes` followed by `EncodeNode(node, nil)` (`EncodeSourceFile` for a `SourceFile` root), run by
/// the pinned sources (gen/goprobe.sh, tests/golden/reencode), against the same in Rust, byte for byte.
/// Covers the server's `SourceFile` encodings and every client-encoded print input, incl. synthesized trees
/// whose wire positions are 0xFFFFFFFF (Go decodes them to -1, Rust to `TextPos::Synthetic`; both write
/// 0xFFFFFFFF back).
#[test]
fn decode_reencode_matches_pinned_go() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let dir = crate_dir().join("tests/golden/reencode");
    let (mut identical, mut both_failed, mut failures) = (0, 0, Vec::new());
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    for f in &names {
        let (base, go) = if let Some(b) = f.strip_suffix(".goreencoded.bin") {
            (b, Ok(std::fs::read(dir.join(f)).unwrap()))
        } else if let Some(b) = f.strip_suffix(".goreencoded.err") {
            (b, Err(std::fs::read_to_string(dir.join(f)).unwrap()))
        } else {
            continue;
        };
        let input_path = [
            crate_dir().join(format!("tests/golden/{base}.bin")),
            crate_dir().join(format!("tests/golden/print/{base}.bin")),
        ]
        .into_iter()
        .find(|p| p.exists())
        .unwrap();
        let input = std::fs::read(input_path).unwrap();
        let rust = decode_nodes(db, &input)
            .map_err(|e| e.to_string())
            .and_then(|d| d.reencode(db).map_err(|e| e.to_string()));
        match (go, rust) {
            (Ok(go), Ok(rust)) => match first_difference(&go, &rust) {
                None => identical += 1,
                Some(d) => failures.push(format!("== {base}\n{d}")),
            },
            (Err(go), Err(rust)) if go.trim().trim_start_matches("panic: ") == rust => {
                both_failed += 1;
            }
            (go, rust) => failures.push(format!(
                "== {base}: go {:?} rust {:?}",
                go.map(|b| b.len()),
                rust.map(|b| b.len())
            )),
        }
    }
    eprintln!(
        "decode+re-encode vs pinned Go: {} cases, {identical} byte-identical, {both_failed} identical failures, {} mismatches",
        identical + both_failed + failures.len(),
        failures.len()
    );
    assert!(identical + both_failed >= 30);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn decoded_visitors_run_in_the_callers_allocation_scope() {
    use tsrs_core::arena::{Region, current_region};
    let db = &tsrs_ast::FileStorage::new(8192);

    let caller = Region::new(4096);
    let _scope = caller.enter();
    let value = {
        let tree = decode_source_file(db, &golden("basic.ts")).unwrap();
        assert!(tree.node(0).is_none());
        assert!(tree.node(usize::MAX).is_none());
        let mut value = None;
        assert!(tree.root().for_each_child(&mut |child| {
            assert!(current_region().unwrap().ptr_eq(&caller));
            let index = child.index().unwrap();
            assert_eq!(tree.node(index).unwrap().loc(), child.loc());
            value = Some(tsrs_core::P::new_owned(db, String::from("kept by caller")));
            true
        }));
        value.unwrap()
    };
    assert_eq!(value.as_str(), "kept by caller");
    assert!(current_region().unwrap().ptr_eq(&caller));
    assert!(decode_nodes(db, &[]).is_err());
    assert!(current_region().unwrap().ptr_eq(&caller));
}
