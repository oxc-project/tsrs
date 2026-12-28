#[test]
fn go_kind_text() {
    assert_eq!(
        tsrs_api::printing::go_kind_text("unexpected node: TypeLiteral"),
        "unexpected node: KindTypeLiteral"
    );
    assert_eq!(
        tsrs_api::printing::go_kind_text("unexpected node: KindTypeLiteral"),
        "unexpected node: KindTypeLiteral"
    );
    assert_eq!(tsrs_api::printing::go_kind_text("index out of range: 3"), "index out of range: 3");
}

// Port of session_printnode_test.go.
mod print_node {
    use tsrs_api::handler::ErrorKind;
    use tsrs_api::printing::{PrintEmitNode, PrintSynthesizedComment, decode_print_node};
    use tsrs_ast::{Kind, Node, SourceFileParseOptions};
    use tsrs_core::collections::OrderedMap;
    use tsrs_core::tspath::Path;
    use tsrs_core::{P, ScriptKind};
    use tsrs_printer::PrinterOptions;
    use tsrs_printer::emitflags::EmitFlags;

    fn encode_print_node_for_test() -> String {
        encode_statement_for_test("type T = { a: string; b: number };")
    }

    fn encode_statement_for_test(text: &str) -> String {
        tsrs_compiler::with_session(|db| {
            let source_file = tsrs_parser::parse_source_file(
                db,
                SourceFileParseOptions {
                    file_name: "/test.ts".to_string(),
                    path: Path::new("/test.ts".to_string()),
                    external_module_indicator_options:
                        tsrs_ast::parseoptions::ExternalModuleIndicatorOptions::default(),
                },
                text,
                ScriptKind::TS,
            );
            let (data, _) = tsrs_api_codec::encode_node(
                db,
                source_file.statements.nodes()[0],
                Some(source_file.get()),
            )
            .unwrap();
            tsrs_api::checker::base64_encode(&data)
        })
    }

    fn emit_nodes(
        entries: impl IntoIterator<Item = (i64, Option<PrintEmitNode>)>,
    ) -> OrderedMap<i64, Option<PrintEmitNode>> {
        entries.into_iter().collect()
    }

    #[test]
    fn insertion_trees_borrow_only_the_request_graph() {
        let snapshot = &tsrs_ast::FileStorage::new(8192);
        let text = "function greet(name: string) {\n    console.log(name);\n}\n";
        let target = tsrs_parser::parse_source_file(
            snapshot,
            SourceFileParseOptions {
                file_name: "/src/index.ts".to_string(),
                path: Path::new("/src/index.ts".to_string()),
                external_module_indicator_options:
                    tsrs_ast::parseoptions::ExternalModuleIndicatorOptions::default(),
            },
            text,
            ScriptKind::TS,
        );
        let position = text.find("    console").unwrap() as u32;
        let encoded = encode_statement_for_test("const x=1;");
        let format = || {
            let request = &tsrs_ast::FileStorage::new(4096);
            let decoded = decode_print_node(request, &encoded, &OrderedMap::default()).unwrap();
            decoded.tree().format_for_insertion(
                target,
                position,
                tsrs_ls::lsutil::get_default_format_code_settings(),
            )
        };
        // Allow one-time initialization of the target's position and indentation caches.
        let result = format();
        assert!(result.starts_with("    "));
        assert!(result.contains("const x = 1;"));
        let before = snapshot.local().used_bytes();
        for _ in 0..16 {
            assert_eq!(format(), result);
        }
        assert_eq!(snapshot.local().used_bytes(), before);
    }

    #[test]
    fn decode_print_node_applies_emit_nodes() {
        tsrs_compiler::with_session(|db| {
            // The encoded root node is at index 1.
            let comments = vec![
                PrintSynthesizedComment {
                    kind: Kind::SingleLineCommentTrivia as i32,
                    text: " single line".to_string(),
                    ..Default::default()
                },
                PrintSynthesizedComment {
                    kind: Kind::MultiLineCommentTrivia as i32,
                    text: " block ".to_string(),
                    ..Default::default()
                },
            ];
            let decoded = decode_print_node(
                db,
                &encode_print_node_for_test(),
                &emit_nodes([(
                    1,
                    Some(PrintEmitNode {
                        emit_flags: EmitFlags::SingleLine.bits(),
                        leading_comments: comments.clone(),
                        trailing_comments: comments.clone(),
                    }),
                )]),
            )
            .unwrap();
            assert_eq!(decoded.tree().root().kind(), Kind::TypeAliasDeclaration);
            assert_eq!(decoded.emit_flags(1), Some(EmitFlags::SingleLine));
            assert_eq!(decoded.leading_comments(1).unwrap().len(), comments.len());
            assert_eq!(decoded.trailing_comments(1).unwrap().len(), comments.len());
        });
    }

    #[test]
    fn decode_print_node_rejects_null_emit_node() {
        tsrs_compiler::with_session(|db| {
            let Err(err) =
                decode_print_node(db, &encode_print_node_for_test(), &emit_nodes([(1, None)]))
            else {
                panic!("a null emit node must be rejected");
            };
            assert_eq!(err.kind, ErrorKind::ClientError);
        });
    }

    #[test]
    fn decode_print_node_rejects_unknown_emit_node_index() {
        tsrs_compiler::with_session(|db| {
            let Err(err) = decode_print_node(
                db,
                &encode_print_node_for_test(),
                &emit_nodes([(1 << 20, Some(PrintEmitNode::default()))]),
            ) else {
                panic!("an emit node index outside the tree must be rejected");
            };
            assert_eq!(err.kind, ErrorKind::ClientError);
        });
    }

    #[test]
    fn decode_print_node_rejects_invalid_comment_kind() {
        tsrs_compiler::with_session(|db| {
            for (name, kind) in [
                ("unknown", 0),
                ("identifier", Kind::Identifier as i32),
                ("negative", -1),
                ("out of range", (1 << 16) | Kind::SingleLineCommentTrivia as i32),
            ] {
                for position in ["leading", "trailing"] {
                    let comments = vec![PrintSynthesizedComment {
                        kind,
                        text: " comment".to_string(),
                        ..Default::default()
                    }];
                    let mut emit_node = PrintEmitNode::default();
                    if position == "leading" {
                        emit_node.leading_comments = comments;
                    } else {
                        emit_node.trailing_comments = comments;
                    }
                    let Err(err) = decode_print_node(
                        db,
                        &encode_print_node_for_test(),
                        &emit_nodes([(1, Some(emit_node))]),
                    ) else {
                        panic!("{name}/{position}: an invalid comment kind must be rejected");
                    };
                    assert_eq!(err.kind, ErrorKind::ClientError, "{name}/{position}");
                }
            }
        });
    }

    // A decoded node takes the parsed node it was created from as its original when the kinds match; a decoded
    // source file stays its own original.
    #[test]
    fn decode_print_node_sets_originals_of_matching_kinds() {
        tsrs_compiler::with_session(|db| {
            let parsed = tsrs_parser::parse_source_file(
                db,
                SourceFileParseOptions {
                    file_name: "/original.ts".to_string(),
                    path: Path::new("/original.ts".to_string()),
                    external_module_indicator_options:
                        tsrs_ast::parseoptions::ExternalModuleIndicatorOptions::default(),
                },
                "foo(1);",
                ScriptKind::TS,
            );
            let statement = parsed.statements.nodes()[0];
            // Index 1 is the encoded statement and index 2 its call expression.
            let decoded = decode_print_node(
                db,
                &encode_statement_for_test("foo(1);"),
                &OrderedMap::default(),
            )
            .unwrap();
            assert!(decoded.accepts_original(1, statement.kind()));
            let call = decoded.tree().root().expression().unwrap();
            assert_eq!(call.kind(), Kind::CallExpression);
            assert_eq!(call.index(), Some(2));
            assert!(!decoded.accepts_original(2, statement.kind()));
            let originals = [(1, statement), (2, statement)].into_iter().collect();
            assert_eq!(decoded.print(db, PrinterOptions::default(), &originals), "foo(1);");

            let (data, _) = tsrs_api_codec::encode_source_file(parsed.get()).unwrap();
            let decoded = decode_print_node(
                db,
                &tsrs_api::checker::base64_encode(&data),
                &OrderedMap::default(),
            )
            .unwrap();
            assert_eq!(decoded.tree().root().kind(), Kind::SourceFile);
            assert!(!decoded.accepts_original(1, parsed.as_node().kind()));
        });
    }

    // Attach comments by the same wire index a client sends in emitNodes.
    fn print_statement_with_comments<'db>(
        db: tsrs_compiler::ProgramDb<'db>,
        text: &str,
        select: impl FnOnce(P<'db, Node<'db>>) -> P<'db, Node<'db>>,
        comment: &str,
        leading: bool,
    ) -> String {
        let file = tsrs_parser::parse_source_file(
            db,
            SourceFileParseOptions {
                file_name: "/test.ts".to_string(),
                path: Path::new("/test.ts".to_string()),
                external_module_indicator_options:
                    tsrs_ast::parseoptions::ExternalModuleIndicatorOptions::default(),
            },
            text,
            ScriptKind::TS,
        );
        let statement = file.statements.nodes()[0];
        let (data, table) = tsrs_api_codec::encode_node(db, statement, Some(file.get())).unwrap();
        let index = table.get_index(tsrs_ast::get_node_id(select(statement)));
        let mut emit = PrintEmitNode::default();
        let comments =
            if leading { &mut emit.leading_comments } else { &mut emit.trailing_comments };
        comments.push(PrintSynthesizedComment {
            kind: Kind::SingleLineCommentTrivia as i32,
            text: comment.to_string(),
            ..Default::default()
        });
        decode_print_node(
            db,
            &tsrs_api::checker::base64_encode(&data),
            &emit_nodes([(i64::from(index), Some(emit))]),
        )
        .unwrap()
        .print(db, PrinterOptions::default(), &OrderedMap::default())
    }

    #[test]
    fn print_node_trailing_single_line_comment_in_single_line_object() {
        tsrs_compiler::with_session(|db| {
            let output = print_statement_with_comments(
                db,
                "const o = { a: 1, b: 2 };",
                |statement| {
                    let object = statement
                        .as_variable_statement()
                        .declaration_list
                        .as_variable_declaration_list()
                        .declarations
                        .nodes()[0]
                        .initializer()
                        .unwrap();
                    object.as_object_literal_expression().properties.nodes()[0]
                },
                " note",
                false,
            );
            assert_eq!(output, "const o = { a: 1 // note\n    , b: 2 };");
        });
    }

    #[test]
    fn print_node_leading_single_line_comment_on_return_operand() {
        tsrs_compiler::with_session(|db| {
            let output = print_statement_with_comments(
                db,
                "function f() { return 1; }",
                |statement| {
                    let return_statement =
                        statement.body().unwrap().as_block().statements.nodes()[0];
                    return_statement.expression().unwrap()
                },
                " comment",
                true,
            );
            assert_eq!(output, "function f() { return (\n// comment\n1); }");
        });
    }

    #[test]
    fn print_node_leading_single_line_comment_on_throw_operand() {
        tsrs_compiler::with_session(|db| {
            let output = print_statement_with_comments(
                db,
                "function f() { throw e; }",
                |statement| {
                    let throw_statement =
                        statement.body().unwrap().as_block().statements.nodes()[0];
                    throw_statement.expression().unwrap()
                },
                " comment",
                true,
            );
            assert_eq!(output, "function f() { throw (\n// comment\ne); }");
        });
    }

    #[test]
    fn print_node_leading_single_line_comment_on_return_leftmost_operand() {
        tsrs_compiler::with_session(|db| {
            let output = print_statement_with_comments(
                db,
                "function f() { return a.b; }",
                |statement| {
                    let return_statement =
                        statement.body().unwrap().as_block().statements.nodes()[0];
                    return_statement.expression().unwrap().expression().unwrap()
                },
                " comment",
                true,
            );
            assert_eq!(output, "function f() { return (\n// comment\na).b; }");
        });
    }
}

// Go's answers to printNode's originalFiles and originalNodes, probed against the Go server built at upstream
// b9f8778ca: originals naming a file outside originalFiles are a client error found before the data is decoded,
// and originals whose files are not cached are skipped. A `None` text is the documented wording difference of
// `print_node_emit_nodes_decode_like_go` (no number literal or reason, unqualified slice element types).
#[test]
fn print_node_original_nodes_like_go() {
    tsrs_compiler::with_session(|db| {
        let dir = crate::common::TempDir::new("printoriginals");
        let s = crate::common::server(db, &dir.dir(), false);
        let parsed = tsrs_parser::parse_source_file(
            db,
            tsrs_ast::SourceFileParseOptions {
                file_name: "/test.ts".to_string(),
                path: tsrs_core::tspath::Path::new("/test.ts".to_string()),
                external_module_indicator_options:
                    tsrs_ast::parseoptions::ExternalModuleIndicatorOptions::default(),
            },
            "foo(/* arg */ 1); // trailing\n",
            tsrs_core::ScriptKind::TS,
        );
        let (data, _) =
            tsrs_api_codec::encode_node(db, parsed.statements.nodes()[0], Some(parsed.get()))
                .unwrap();
        let data = crate::common::quote(&tsrs_api::checker::base64_encode(&data));
        let uncached = r#"{"fileName":"/test.ts","path":"/test.ts","contentHash":"00000000000000000000000000000000","parseOptionsKey":"0","scriptKind":3,"nodeId":"1"}"#;
        let printed = tsrs_core::json::Value::String("foo(1);".to_string());
        for extra in [
            r#""originalNodes":{"1":null}"#.to_string(),
            r#""originalFiles":[null],"originalNodes":{"1":{"file":0,"index":1}}"#.to_string(),
            format!(
                r#""originalFiles":[{uncached}],"originalNodes":{{"1":{{"file":0,"index":1}}}}"#
            ),
        ] {
            let r = crate::common::call(&s, "printNode", &format!(r#"{{"data":{data},{extra}}}"#));
            assert_eq!(r, printed, "{extra}");
        }
        let client = "api: client error: ";
        let decode = "api: invalid request: failed to unmarshal *api.PrintNodeParams: json: ";
        for (params, go) in [
            (
                format!(r#"{{"data":{data},"originalNodes":{{"1":{{"file":0,"index":1}}}}}}"#),
                Some(format!("{client}original node 1 references file 0 outside of originalFiles")),
            ),
            (
                format!(
                    r#"{{"data":{data},"originalFiles":[{uncached}],"originalNodes":{{"1":{{"file":1,"index":1}}}}}}"#
                ),
                Some(format!("{client}original node 1 references file 1 outside of originalFiles")),
            ),
            (
                format!(
                    r#"{{"data":{data},"originalFiles":null,"originalNodes":{{"1":{{"file":0,"index":1}}}}}}"#
                ),
                Some(format!("{client}original node 1 references file 0 outside of originalFiles")),
            ),
            (
                r#"{"data":"!!","originalNodes":{"1":{"file":3,"index":1}}}"#.to_string(),
                Some(format!("{client}original node 1 references file 3 outside of originalFiles")),
            ),
            (format!(r#"{{"data":{data},"originalFiles":1}}"#), None),
            (
                format!(r#"{{"data":{data},"originalFiles":[1]}}"#),
                Some(format!(
                    r#"{decode}cannot unmarshal JSON number into Go api.SourceFileDescriptor within "/originalFiles/0""#
                )),
            ),
            (
                format!(r#"{{"data":{data},"originalFiles":[{{"fileName":1}}]}}"#),
                Some(format!(
                    r#"{decode}cannot unmarshal JSON number into Go tspath.RootedFilePath within "/originalFiles/0/fileName""#
                )),
            ),
            (
                format!(r#"{{"data":{data},"originalNodes":[]}}"#),
                Some(format!(
                    r#"{decode}cannot unmarshal JSON array into Go map[int]*api.PrintOriginalNode within "/originalNodes""#
                )),
            ),
            (
                format!(r#"{{"data":{data},"originalNodes":{{"a":{{}}}}}}"#),
                Some(format!(
                    r#"{decode}cannot unmarshal JSON string "a" into Go int within "/originalNodes/a": invalid syntax"#
                )),
            ),
            (
                format!(r#"{{"data":{data},"originalNodes":{{"1":1}}}}"#),
                Some(format!(
                    r#"{decode}cannot unmarshal JSON number into Go api.PrintOriginalNode within "/originalNodes/1""#
                )),
            ),
            (
                format!(r#"{{"data":{data},"originalNodes":{{"1":{{"file":"x"}}}}}}"#),
                Some(format!(
                    r#"{decode}cannot unmarshal JSON string into Go uint32 within "/originalNodes/1/file""#
                )),
            ),
            (format!(r#"{{"data":{data},"originalNodes":{{"1":{{"file":0,"index":-1}}}}}}"#), None),
            (
                format!(
                    r#"{{"data":{data},"originalNodes":{{"1":{{"file":0,"index":4294967296}}}}}}"#
                ),
                None,
            ),
        ] {
            let e = crate::common::call_err(&s, "printNode", &params);
            match go {
                Some(go) => assert_eq!(e, go, "{params}"),
                None => {
                    assert!(
                        e.starts_with(&format!("{decode}cannot unmarshal JSON ")),
                        "{params}: {e}"
                    );
                }
            }
        }
    });
}

// Go's answers to printNode params with malformed emitNodes, recorded from the pinned Go `unmarshalPayload`
// (encoding/json/v2) and `decodePrintNode`. A `None` text is a documented wording difference (Go adds the number
// literal and `: invalid syntax`, and qualifies slice element types), checked up to the field.
#[test]
fn print_node_emit_nodes_decode_like_go() {
    tsrs_compiler::with_session(|db| {
        let dir = crate::common::TempDir::new("printnode");
        let s = crate::common::server(db, &dir.dir(), false);
        let prefix = "api: invalid request: failed to unmarshal *api.PrintNodeParams: ";
        for (emit_nodes, go) in [
            (
                r"[]",
                Some(
                    r#"json: cannot unmarshal JSON array into Go map[int]*api.PrintEmitNode within "/emitNodes""#,
                ),
            ),
            (
                r"1",
                Some(
                    r#"json: cannot unmarshal JSON number into Go map[int]*api.PrintEmitNode within "/emitNodes""#,
                ),
            ),
            (
                r#"{"a":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "a" into Go int within "/emitNodes/a": invalid syntax"#,
                ),
            ),
            (
                r#"{"01":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "01" into Go int within "/emitNodes/01": invalid syntax"#,
                ),
            ),
            (
                r#"{"+1":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "+1" into Go int within "/emitNodes/+1": invalid syntax"#,
                ),
            ),
            (
                r#"{"1.0":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "1.0" into Go int within "/emitNodes/1.0": invalid syntax"#,
                ),
            ),
            (
                r#"{"1e3":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "1e3" into Go int within "/emitNodes/1e3": invalid syntax"#,
                ),
            ),
            (
                r#"{"":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "" into Go int within "/emitNodes/": invalid syntax"#,
                ),
            ),
            (
                r#"{" 1":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string " 1" into Go int within "/emitNodes/ 1": invalid syntax"#,
                ),
            ),
            (
                r#"{"9223372036854775808":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "9223372036854775808" into Go int within "/emitNodes/9223372036854775808": value out of range"#,
                ),
            ),
            (
                r#"{"-9223372036854775809":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "-9223372036854775809" into Go int within "/emitNodes/-9223372036854775809": value out of range"#,
                ),
            ),
            (
                r#"{"99999999999999999999999":{}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "99999999999999999999999" into Go int within "/emitNodes/99999999999999999999999": value out of range"#,
                ),
            ),
            (
                r#"{"1":1}"#,
                Some(
                    r#"json: cannot unmarshal JSON number into Go api.PrintEmitNode within "/emitNodes/1""#,
                ),
            ),
            (
                r#"{"1":"x"}"#,
                Some(
                    r#"json: cannot unmarshal JSON string into Go api.PrintEmitNode within "/emitNodes/1""#,
                ),
            ),
            (
                r#"{"1":[]}"#,
                Some(
                    r#"json: cannot unmarshal JSON array into Go api.PrintEmitNode within "/emitNodes/1""#,
                ),
            ),
            (r#"{"1":{"emitFlags":-1}}"#, None),
            (r#"{"1":{"emitFlags":4294967296}}"#, None),
            (r#"{"1":{"emitFlags":1e1}}"#, None),
            (
                r#"{"1":{"emitFlags":"1"}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string into Go uint32 within "/emitNodes/1/emitFlags""#,
                ),
            ),
            (r#"{"1":{"leadingComments":{}}}"#, None),
            (
                r#"{"1":{"leadingComments":[1]}}"#,
                Some(
                    r#"json: cannot unmarshal JSON number into Go api.PrintSynthesizedComment within "/emitNodes/1/leadingComments/0""#,
                ),
            ),
            (
                r#"{"1":{"trailingComments":[{"kind":"x"}]}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string into Go int32 within "/emitNodes/1/trailingComments/0/kind""#,
                ),
            ),
            (r#"{"1":{"leadingComments":[{"kind":2147483648}]}}"#, None),
            (
                r#"{"1":{"leadingComments":[{"kind":2,"text":1}]}}"#,
                Some(
                    r#"json: cannot unmarshal JSON number into Go string within "/emitNodes/1/leadingComments/0/text""#,
                ),
            ),
            (
                r#"{"1":{"leadingComments":[{"kind":2,"hasLeadingNewLine":"x"}]}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string into Go bool within "/emitNodes/1/leadingComments/0/hasLeadingNewLine""#,
                ),
            ),
            (r#"{"1":{},"2":{"emitFlags":-1}}"#, None),
            (
                r#"{"a":{},"1":{"emitFlags":-1}}"#,
                Some(
                    r#"json: cannot unmarshal JSON string "a" into Go int within "/emitNodes/a": invalid syntax"#,
                ),
            ),
            (
                r#"{"0":{},"-0":{"emitFlags":5}}"#,
                Some(r#"jsontext: duplicate object member name "-0" within "/emitNodes""#),
            ),
            (
                r#"{"0":{"emitFlags":3},"-0":null}"#,
                Some(r#"jsontext: duplicate object member name "-0" within "/emitNodes""#),
            ),
            (
                r#"{"1":{},"1":{}}"#,
                Some(r#"jsontext: duplicate object member name "1" within "/emitNodes""#),
            ),
        ] {
            let e = crate::common::call_err(
                &s,
                "printNode",
                &format!(r#"{{"data":"","emitNodes":{emit_nodes}}}"#),
            );
            match go {
                Some(go) => assert_eq!(e, format!("{prefix}{go}"), "{emit_nodes}"),
                None => assert!(
                    e.starts_with(&format!("{prefix}json: cannot unmarshal JSON ")),
                    "{emit_nodes}: {e}"
                ),
            }
        }
        // Decoded like Go: a null element is a zero-value comment, and its kind is checked before the AST is decoded.
        assert_eq!(
            crate::common::call_err(
                &s,
                "printNode",
                r#"{"data":"","emitNodes":{"1":{"leadingComments":[null]}}}"#
            ),
            "api: client error: invalid synthetic comment kind 0 for node 1"
        );
        for emit_nodes in [r"null", r#"{"-0":{}}"#, r#"{"-1":{"emitFlags":null}}"#, r#"{"1":null}"#]
        {
            let e = crate::common::call_err(
                &s,
                "printNode",
                &format!(r#"{{"data":"","emitNodes":{emit_nodes}}}"#),
            );
            assert_eq!(
                e, "api: client error: failed to decode AST: data too short for header: 0 bytes",
                "{emit_nodes}"
            );
        }
    });
}
