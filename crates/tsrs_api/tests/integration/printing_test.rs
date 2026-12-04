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
    use tsrs_core::{P, ScriptKind, TextRange};
    use tsrs_printer::emitcontext::{EmitContext, SynthesizedComment};
    use tsrs_printer::emitflags::EmitFlags;
    use tsrs_printer::{PrintHandlers, PrinterOptions, new_printer};

    fn encode_print_node_for_test() -> String {
        encode_statement_for_test("type T = { a: string; b: number };")
    }

    fn encode_statement_for_test(text: &str) -> String {
        let source_file = tsrs_parser::parse_source_file(
            SourceFileParseOptions {
                file_name: "/test.ts".to_string(),
                path: Path::new("/test.ts".to_string()),
                external_module_indicator_options:
                    tsrs_ast::parseoptions::ExternalModuleIndicatorOptions::default(),
            },
            text,
            ScriptKind::TS,
        );
        let (data, _) =
            tsrs_api_codec::encode_node(source_file.statements.nodes()[0], Some(source_file.get()))
                .unwrap();
        tsrs_api::checker::base64_encode(&data)
    }

    fn emit_nodes(
        entries: impl IntoIterator<Item = (i64, Option<PrintEmitNode>)>,
    ) -> OrderedMap<i64, Option<PrintEmitNode>> {
        entries.into_iter().collect()
    }

    #[test]
    fn decode_print_node_applies_emit_nodes() {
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
        let (decoded, emit_context) = decode_print_node(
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
        let _scope = decoded.region().enter();
        let node = decoded.root();
        assert_eq!(node.kind(), Kind::TypeAliasDeclaration);
        assert_eq!(emit_context.emit_flags(node), EmitFlags::SingleLine);
        assert_eq!(emit_context.get_synthetic_leading_comments(node).len(), comments.len());
        assert_eq!(emit_context.get_synthetic_trailing_comments(node).len(), comments.len());
    }

    #[test]
    fn decode_print_node_rejects_null_emit_node() {
        let Err(err) = decode_print_node(&encode_print_node_for_test(), &emit_nodes([(1, None)]))
        else {
            panic!("a null emit node must be rejected");
        };
        assert_eq!(err.kind, ErrorKind::ClientError);
    }

    #[test]
    fn decode_print_node_rejects_unknown_emit_node_index() {
        let Err(err) = decode_print_node(
            &encode_print_node_for_test(),
            &emit_nodes([(1 << 20, Some(PrintEmitNode::default()))]),
        ) else {
            panic!("an emit node index outside the tree must be rejected");
        };
        assert_eq!(err.kind, ErrorKind::ClientError);
    }

    #[test]
    fn decode_print_node_rejects_invalid_comment_kind() {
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
                    &encode_print_node_for_test(),
                    &emit_nodes([(1, Some(emit_node))]),
                ) else {
                    panic!("{name}/{position}: an invalid comment kind must be rejected");
                };
                assert_eq!(err.kind, ErrorKind::ClientError, "{name}/{position}");
            }
        }
    }

    // printStatementWithComments decodes a statement the way handlePrintNode does, lets the caller
    // attach synthetic comments to one of its nodes, and prints it without a source file.
    fn print_statement_with_comments(
        text: &str,
        attach: impl FnOnce(P<Node>, P<EmitContext>),
    ) -> String {
        let (decoded, emit_context) =
            decode_print_node(&encode_statement_for_test(text), &OrderedMap::default()).unwrap();
        let _scope = decoded.region().enter();
        let node = decoded.root();
        attach(node, emit_context);
        new_printer(PrinterOptions::default(), PrintHandlers::default(), Some(emit_context))
            .emit(node, None)
    }

    fn single_line_comment(text: &str) -> Vec<SynthesizedComment> {
        vec![SynthesizedComment {
            kind: Kind::SingleLineCommentTrivia,
            loc: TextRange::synthetic(),
            has_leading_new_line: false,
            has_trailing_new_line: false,
            text: text.to_string(),
        }]
    }

    #[test]
    fn print_node_trailing_single_line_comment_in_single_line_object() {
        let output = print_statement_with_comments(
            "const o = { a: 1, b: 2 };",
            |statement, emit_context| {
                let object = statement
                    .as_variable_statement()
                    .declaration_list
                    .as_variable_declaration_list()
                    .declarations
                    .nodes()[0]
                    .initializer()
                    .unwrap();
                emit_context.set_synthetic_trailing_comments(
                    object.as_object_literal_expression().properties.nodes()[0],
                    single_line_comment(" note"),
                );
            },
        );
        assert_eq!(output, "const o = { a: 1 // note\n    , b: 2 };");
    }

    #[test]
    fn print_node_leading_single_line_comment_on_return_operand() {
        let output = print_statement_with_comments(
            "function f() { return 1; }",
            |statement, emit_context| {
                let return_statement = statement.body().unwrap().as_block().statements.nodes()[0];
                emit_context.set_synthetic_leading_comments(
                    return_statement.expression().unwrap(),
                    single_line_comment(" comment"),
                );
            },
        );
        assert_eq!(output, "function f() { return (\n// comment\n1); }");
    }

    #[test]
    fn print_node_leading_single_line_comment_on_throw_operand() {
        let output = print_statement_with_comments(
            "function f() { throw e; }",
            |statement, emit_context| {
                let throw_statement = statement.body().unwrap().as_block().statements.nodes()[0];
                emit_context.set_synthetic_leading_comments(
                    throw_statement.expression().unwrap(),
                    single_line_comment(" comment"),
                );
            },
        );
        assert_eq!(output, "function f() { throw (\n// comment\ne); }");
    }

    #[test]
    fn print_node_leading_single_line_comment_on_return_leftmost_operand() {
        let output = print_statement_with_comments(
            "function f() { return a.b; }",
            |statement, emit_context| {
                let return_statement = statement.body().unwrap().as_block().statements.nodes()[0];
                emit_context.set_synthetic_leading_comments(
                    return_statement.expression().unwrap().expression().unwrap(),
                    single_line_comment(" comment"),
                );
            },
        );
        assert_eq!(output, "function f() { return (\n// comment\na).b; }");
    }
}

// Go's answers to printNode params with malformed emitNodes, recorded from the pinned Go `unmarshalPayload`
// (encoding/json/v2) and `decodePrintNode`. A `None` text is a documented wording difference (Go adds the number
// literal and `: invalid syntax`, and qualifies slice element types), checked up to the field.
#[test]
fn print_node_emit_nodes_decode_like_go() {
    let dir = crate::common::TempDir::new("printnode");
    let s = crate::common::session(&dir.dir(), false);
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
    for emit_nodes in [r"null", r#"{"-0":{}}"#, r#"{"-1":{"emitFlags":null}}"#, r#"{"1":null}"#] {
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
}
