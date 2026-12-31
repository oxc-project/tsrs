use tsrs_ast::Kind;
use tsrs_core::stringutil;

use tsrs_scanner::TokenStorage;
use tsrs_scanner::utilities::normalize_jsdoc_type_source_text;

#[test]
fn borrowed_scanner_keeps_values_in_its_own_storage() {
    let source = String::from(r#"name "a\nb" 1_234 0xff 1_2n"#);
    let storage = TokenStorage::default();
    let target = tsrs_core::arena::Region::new(4096);
    let (literal, number, bigint) = {
        let _scope = target.enter();
        let before = target.used_bytes();
        let mut scanner = storage.scanner(&source);
        assert_eq!(scanner.scan(), Kind::Identifier);
        assert_eq!(scanner.token_value().as_ptr(), source.as_ptr());
        assert_eq!(scanner.scan(), Kind::StringLiteral);
        let position = scanner.mark();
        let literal = scanner.token_value();
        assert_eq!(scanner.scan(), Kind::NumericLiteral);
        let number = scanner.token_value();
        scanner.rewind(position);
        assert_eq!(scanner.token_value(), literal);
        scanner.reset();
        scanner.set_text(&source[source.find("0xff").unwrap()..]);
        assert_eq!(scanner.scan(), Kind::NumericLiteral);
        assert_eq!(scanner.token_value(), "255");
        assert_eq!(scanner.scan(), Kind::BigIntLiteral);
        let bigint = scanner.token_value();
        assert_eq!(target.used_bytes(), before);
        (literal, number, bigint)
    };
    drop(target);
    assert_eq!((literal, number, bigint), ("a\nb", "1234", "12n"));
}

#[test]
fn borrowed_scan_can_end_inside_a_character() {
    let text = String::from("abcπ");
    let storage = TokenStorage::default();
    let mut scanner = storage.scanner(&text);
    scanner.set_text_with_end(&text, 4);
    assert_eq!(scanner.scan(), Kind::Identifier);
    assert_eq!(scanner.token_value(), "abc");
    scanner.scan();
    assert_eq!(scanner.token_text(), "\u{fffd}");
}

#[test]
fn comment_ranges_accept_a_borrowed_buffer() {
    let (leading, trailing) = {
        let source = String::from("/*a*/x //b\n");
        let leading = tsrs_scanner::get_leading_comment_ranges(&source, 0).next().unwrap();
        let trailing = tsrs_scanner::get_trailing_comment_ranges(&source, 6).next().unwrap();
        (leading, trailing)
    };
    assert_eq!(leading.text_range, tsrs_core::TextRange::new(0, 5));
    assert_eq!(trailing.text_range, tsrs_core::TextRange::new(7, 10));
    assert!(trailing.has_trailing_new_line);
}

#[test]
fn test_scan_source_keyword() {
    let storage = TokenStorage::default();
    let mut scanner = storage.scanner("source sourceValue");
    assert_eq!(scanner.scan(), Kind::SourceKeyword);
    assert_eq!(tsrs_scanner::token_to_string(Kind::SourceKeyword), "source");
    assert_eq!(tsrs_scanner::string_to_token("source"), Kind::SourceKeyword);
    assert_eq!(scanner.scan(), Kind::Identifier);
    assert_eq!(scanner.token_value(), "sourceValue");
}

#[test]
fn ascii_identifier_boundaries() {
    let storage = TokenStorage::default();
    for (prefix, kind) in [("", Kind::Identifier), ("#", Kind::PrivateIdentifier)] {
        // The scanner consumes the first letter before scanning 32-byte batches.
        for len in [1, 2, 3, 30, 31, 32, 33, 34, 63, 64, 65, 66] {
            let name = format!("{prefix}{}", "a".repeat(len));
            for (suffix, value) in [("", ""), ("π", "π"), (r"\u03c0", "π")] {
                // A short name can land either in the tail or in a full batch.
                for padding in ["", "                                "] {
                    let source = format!("{name}{suffix};{padding}");
                    let mut scanner = storage.scanner(&source);
                    assert_eq!(scanner.scan(), kind, "{source}");
                    assert_eq!(scanner.token_value(), format!("{name}{value}"), "{source}");
                    assert_eq!(scanner.token_end() as usize, name.len() + suffix.len(), "{source}");
                    assert_eq!(scanner.scan(), Kind::SemicolonToken, "{source}");
                }
            }
            let text = format!("{name}π");
            let mut scanner = storage.scanner("");
            scanner.set_text_with_end(&text, name.len() as u32);
            assert_eq!(scanner.scan(), kind);
            assert_eq!(scanner.token_value(), name);
            assert_eq!(scanner.scan(), Kind::EndOfFile);
        }
    }
}

#[test]
fn cooked_tokens_survive_buffer_growth_and_rewind() {
    let tail = "🦀".repeat(2048);
    let text = format!(r#"#\u0061b\u03c0 "\n{tail}" `\u03c0!` 1_234"#);
    let storage = TokenStorage::default();
    let mut scanner = storage.scanner(&text);
    assert_eq!(scanner.scan(), Kind::PrivateIdentifier);
    let identifier = scanner.mark();
    assert_eq!(scanner.token_value(), "#abπ");
    assert_eq!(scanner.scan(), Kind::StringLiteral);
    let literal = scanner.token_value();
    assert_eq!(literal.strip_prefix('\n'), Some(tail.as_str()));
    assert_eq!(scanner.scan(), Kind::NoSubstitutionTemplateLiteral);
    assert_eq!(scanner.token_value(), "π!");
    assert_eq!(scanner.scan(), Kind::NumericLiteral);
    assert_eq!(scanner.token_value(), "1234");
    scanner.rewind(identifier);
    assert_eq!(scanner.token_value(), "#abπ");
    assert_eq!(literal.strip_prefix('\n'), Some(tail.as_str()));
    assert_eq!(scanner.scan(), Kind::StringLiteral);
    assert_eq!(scanner.token_value(), literal);
}

#[test]
fn test_scan_string_preserves_lone_surrogates() {
    let storage = TokenStorage::default();
    let mut s = storage.scanner(r#""🦀퟿\ud800\ud801🦀""#);
    assert_eq!(s.scan(), Kind::StringLiteral);
    let expected = String::from("🦀")
        + &stringutil::encode_js_string_rune(0xD7FF)
        + &stringutil::encode_js_string_rune(0xD800)
        + &stringutil::encode_js_string_rune(0xD801)
        + "🦀";
    assert_eq!(s.token_value().as_bytes(), expected.as_bytes());
    for (source, expected) in [
        (r#""\uD800""#, 0xD800),
        (r#""\u{DFFF}""#, 0xDFFF),
        (r#""\uFFFD""#, 0xFFFD),
        (r#""\uD83D\uDE00""#, 0x1F600),
        (r#""\uFDD0""#, 0xFDD0),
        (r#""\uFDEF""#, 0xFDEF),
    ] {
        s.set_text(source);
        assert_eq!(s.scan(), Kind::StringLiteral);
        let value = s.token_value();
        assert!(std::str::from_utf8(value.as_bytes()).is_ok(), "{source}");
        assert_eq!(stringutil::decode_js_string_rune(value), (expected, value.len()), "{source}");
    }
    s.set_text("\u{22}\u{FDD0}\u{FDE0}\u{FDE0}\u{22} `\\uFDD0\\uFDE0\\uFDE0`");
    assert_eq!(s.scan(), Kind::StringLiteral);
    let literal = s.token_value();
    assert_ne!(literal, stringutil::encode_js_string_rune(0xD800));
    assert_eq!(s.scan(), Kind::NoSubstitutionTemplateLiteral);
    assert_eq!(s.token_value(), literal);
}

#[test]
fn test_normalize_jsdoc_type_source_text() {
    let tests: &[(&str, &str, &[&str])] = &[
        ("single line", " \t* \tFoo", &["Foo"]),
        (
            "ECMAScript line breaks",
            "Foo\r\n * Bar\r\t* Baz\u{2028} * Qux\u{2029}* Quux",
            &["Foo", "Bar", "Baz", "Qux", "Quux"],
        ),
        ("blank and trailing lines", "Foo\r\n *\r\n", &["Foo", "", ""]),
        ("line without marker", "Foo\n  Bar", &["Foo", "Bar"]),
        ("only leading marker", "**Foo", &["*Foo"]),
    ];
    for &(name, text, expected_lines) in tests {
        let expected = expected_lines.join("\n");
        assert_eq!(normalize_jsdoc_type_source_text(text), expected, "{name}");
    }
}

#[test]
fn test_mark_rewind_restores_token_and_comment_directives() {
    let storage = TokenStorage::default();
    let mut s = storage.scanner("a // @ts-ignore\nb /* @ts-expect-error */ c");
    assert_eq!(s.scan(), Kind::Identifier);
    let state = s.mark();
    assert_eq!(s.scan(), Kind::Identifier);
    assert_eq!(s.token_value(), "b");
    assert_eq!(s.comment_directives().len(), 1);
    assert_eq!(s.scan(), Kind::Identifier);
    assert_eq!(s.comment_directives().len(), 2);
    s.rewind(state);
    assert_eq!(s.token_value(), "a");
    assert_eq!(s.comment_directives().len(), 0);
    assert_eq!(s.scan(), Kind::Identifier);
    assert_eq!(s.token_value(), "b");
    assert_eq!(s.comment_directives().len(), 1);
}

#[test]
fn test_saved_state_preserves_directives_across_text_changes() {
    let storage = TokenStorage::default();
    let mut s = storage.scanner("");
    let text = "// @ts-ignore\na /* @ts-expect-error */ b";
    s.set_text(text);
    assert_eq!(s.scan(), Kind::Identifier);
    let directive = s.comment_directives()[0];
    let saved = s.take_state();
    s.set_text("// @ts-expect-error\nc");
    let temporary_start = s.mark();
    assert_eq!(s.scan(), Kind::Identifier);
    assert_eq!(s.comment_directives().len(), 1);
    s.rewind(temporary_start);
    assert_eq!(s.comment_directives().len(), 0);
    assert_eq!(s.scan(), Kind::Identifier);
    assert_eq!(s.comment_directives()[0].kind, tsrs_ast::CommentDirectiveKind::ExpectError);
    let temporary = s.take_state();
    s.set_text("d");
    assert_eq!(s.scan(), Kind::Identifier);
    assert_eq!(s.comment_directives().len(), 0);
    s.set_text("// @ts-expect-error\nc");
    s.restore_state(temporary);
    assert_eq!(s.token_value(), "c");
    assert_eq!(s.comment_directives().len(), 1);
    s.set_text(text);
    s.restore_state(saved);
    assert_eq!(s.token_value(), "a");
    assert_eq!(s.comment_directives().len(), 1);
    assert_eq!(s.comment_directives()[0].loc, directive.loc);
    assert_eq!(s.comment_directives()[0].kind, directive.kind);
    assert_eq!(s.scan(), Kind::Identifier);
    assert_eq!(s.token_value(), "b");
    assert_eq!(s.comment_directives().len(), 2);
    assert_eq!(s.comment_directives()[1].kind, tsrs_ast::CommentDirectiveKind::ExpectError);
}

#[test]
fn test_comment_directives_scale_linearly() {
    // Copying every preceding directive would retain over 30 GB for this input.
    let mut source = String::from("export const values: number[] = [];\n");
    for _ in 0..75000 {
        source.push_str("// @ts-ignore -- note\n");
        source.push_str("values.push(0);\n");
    }
    let storage = TokenStorage::default();
    let mut s = storage.scanner(&source);
    while s.scan() != Kind::EndOfFile {}
    assert_eq!(s.comment_directives().len(), 75000);
}

#[test]
fn test_errors_are_buffered_in_report_order() {
    let storage = TokenStorage::default();
    let mut s = storage.scanner("'abc\n1__2");
    s.set_on_error(true);
    assert_eq!(s.scan(), Kind::StringLiteral);
    let errors = s.take_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].message.code(), tsrs_diagnostics::UNTERMINATED_STRING_LITERAL.code());
    assert_eq!((errors[0].start, errors[0].length), (4, 0));
    assert_eq!(s.scan(), Kind::NumericLiteral);
    assert_eq!(s.token_value(), "12");
    let errors = s.take_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].message.code(),
        tsrs_diagnostics::MULTIPLE_CONSECUTIVE_NUMERIC_SEPARATORS_ARE_NOT_PERMITTED.code()
    );
    assert!(!s.has_errors());
}

#[test]
fn test_is_jsdoc_type_expression_or_child() {
    fn with<'db>(
        n: tsrs_core::P<'db, tsrs_ast::Node<'db>>,
        flags: NodeFlags,
        parent: Option<tsrs_core::P<'db, tsrs_ast::Node<'db>>>,
    ) -> tsrs_core::P<'db, tsrs_ast::Node<'db>> {
        n.set_flags(flags);
        n.set_parent(parent);
        n
    }

    use tsrs_ast::{NodeFactory, NodeFlags};
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);

    let name = f.new_identifier("T");
    let js_doc_type = with(f.new_type_reference_node(name, None), NodeFlags::JSDoc, None);
    let js_doc_type_child = with(f.new_identifier("a"), NodeFlags::JSDoc, Some(js_doc_type));
    let members = f.new_node_list(vec![]);
    let reparsed_type = with(f.new_type_literal_node(members), NodeFlags::Reparsed, None);
    let reparsed_type_child = with(f.new_identifier("b"), NodeFlags::Reparsed, Some(reparsed_type));
    let name = f.new_identifier("U");
    let ordinary_type = f.new_type_reference_node(name, None);
    let (tag_name, param_name) = (f.new_identifier("param"), f.new_identifier("p"));
    let js_doc_tag = with(
        f.new_jsdoc_parameter_or_property_tag(
            Kind::JSDocParameterTag,
            tag_name,
            param_name,
            false,
            None,
            false,
            None,
        ),
        NodeFlags::JSDoc,
        None,
    );
    let js_doc_tag_child = with(f.new_identifier("c"), NodeFlags::JSDoc, Some(js_doc_tag));
    let type_expression = f.new_jsdoc_type_expression(ordinary_type);

    let tests = [
        ("type expression", type_expression, true),
        ("JSDoc type", js_doc_type, true),
        ("JSDoc type child", js_doc_type_child, true),
        ("reparsed type", reparsed_type, true),
        ("reparsed type child", reparsed_type_child, true),
        ("ordinary type", ordinary_type, false),
        ("other JSDoc child", js_doc_tag_child, false),
    ];
    for (name, node, expected) in tests {
        assert_eq!(
            tsrs_scanner::utilities::is_jsdoc_type_expression_or_child(node),
            expected,
            "{name}"
        );
    }
}

#[test]
fn test_get_text_of_node_from_jsdoc_type_preserves_asterisk_type() {
    use tsrs_ast::{NodeFactory, NodeFlags};
    let db = &tsrs_ast::FileStorage::new(8192);

    let source_text = ["", " * *"].join("\n");
    let f = NodeFactory::fresh(db);
    let node = f.new_jsdoc_all_type();
    node.set_flags(NodeFlags::JSDoc);
    node.set_loc(db, tsrs_core::TextRange::new(0, u32::try_from(source_text.len()).unwrap()));
    assert_eq!(
        tsrs_scanner::get_text_of_node_from_source_text(
            &source_text,
            node,
            false /*includeTrivia*/
        ),
        "*"
    );
}

#[test]
fn test_conflict_marker_line_start() {
    let tests: [(&str, &[u8], bool); 18] = [
        ("start of file", b"", true),
        ("line feed", b"\n", true),
        ("carriage return", b"\r", true),
        ("CRLF", b"\r\n", true),
        ("line separator", "\u{2028}".as_bytes(), true),
        ("paragraph separator", "\u{2029}".as_bytes(), true),
        ("text then line separator", "a\u{2028}".as_bytes(), true),
        ("one ASCII byte", b"a", false),
        ("two ASCII bytes", b"ab", false),
        ("ASCII after line feed", b"\nab", false),
        ("spaces after line feed", b"\n  ", false),
        ("two byte rune after line feed", "\né".as_bytes(), false),
        ("three byte rune after line feed", "\n€".as_bytes(), false),
        ("four byte rune after line feed", "\n🦀".as_bytes(), false),
        ("ASCII after line separator", "\u{2028}ab".as_bytes(), false),
        ("ASCII after paragraph separator", "\u{2029}ab".as_bytes(), false),
        ("invalid UTF-8 byte", b"\xff", false),
        ("invalid UTF-8 after line feed", b"\n\xff\xfe", false),
    ];

    for (name, prefix, expected) in tests {
        for marker in ["<<<<<<< x", "======= x", ">>>>>>> x", "||||||| x"] {
            let text = [prefix, marker.as_bytes()].concat();
            let pos = u32::try_from(prefix.len()).unwrap();
            assert_eq!(
                tsrs_scanner::is_conflict_marker_trivia(&text, pos),
                expected,
                "{name}: {text:?}"
            );
        }
    }
}

#[test]
fn test_lookup_keyword_matches_keyword_map() {
    use tsrs_scanner::{TEXT_TO_KEYWORD, get_identifier_token, lookup_keyword};
    let is_keyword = |text: &str| TEXT_TO_KEYWORD.iter().any(|&(keyword, _)| keyword == text);
    for &(text, kind) in TEXT_TO_KEYWORD {
        assert_eq!(lookup_keyword(text), kind, "{text}");
        assert_eq!(get_identifier_token(text), kind, "{text}");
        // Beyond Go's list: the keyword with a non-ASCII last byte or first character.
        for other in [
            format!("{text}s"),
            text[..text.len() - 1].to_string(),
            text[..1].to_uppercase() + &text[1..],
            format!("x{}", &text[1..]),
            format!("_{text}"),
            format!("{text}é"),
            format!("é{}", &text[1..]),
        ] {
            if !is_keyword(&other) {
                assert_eq!(lookup_keyword(&other), Kind::Unknown, "{other}");
                assert_eq!(get_identifier_token(&other), Kind::Identifier, "{other}");
            }
        }
    }
    for text in ["", "a", "\x00\x00", "élse"] {
        assert_eq!(lookup_keyword(text), Kind::Unknown, "{text}");
        assert_eq!(get_identifier_token(text), Kind::Identifier, "{text}");
    }
}

// https://github.com/microsoft/TypeScript/issues/65076
// A literal U+FFFD in a regex character-class range must not be mistaken for
// utf8.RuneError (which is the same code point, but only signals invalid UTF-8
// when DecodeRune returns size 1).
#[test]
fn test_reg_exp_literal_replacement_character_in_class_range() {
    let fffd = "\u{FFFD}"; // U+FFFD, encoded as the 3-byte UTF-8 sequence
    assert_eq!(fffd.len(), 3);

    let tests = [
        ("range ending in literal U+FFFD", format!(r"export const r = /[\uFFF9-{fffd}]/;")),
        (
            "range ending in literal U+FFFD with u flag",
            format!(r"export const r = /[\uFFF9-{fffd}]/u;"),
        ),
        ("escaped U+FFFD range end", r"export const r = /[\uFFF9-\uFFFD]/;".to_string()),
        ("lone literal U+FFFD", format!("export const r = /{fffd}/;")),
        ("range starting with literal U+FFFD", format!(r"export const r = /[{fffd}-\uFFFF]/;")),
    ];

    for (name, text) in tests {
        let storage = TokenStorage::default();
        let mut s = storage.scanner(&text);
        s.set_on_error(true);
        let mut codes = Vec::new();
        loop {
            let mut tok = s.scan();
            if tok == Kind::SlashToken || tok == Kind::SlashEqualsToken {
                tok = s.re_scan_slash_token(true);
            }
            codes.extend(s.take_errors().iter().map(|e| e.message.code()));
            if tok == Kind::EndOfFile {
                break;
            }
        }
        for &code in &codes {
            assert!(
                code != 1516 && code != 1517,
                "{name}: unexpected regex character-class diagnostic {code} for {text:?} (got {codes:?})"
            );
        }
    }
}

#[test]
fn resetting_before_a_list_terminator_clears_cooked_text() {
    for (source, terminator) in
        [(r#""x\ny"}next"#, Kind::CloseBraceToken), (r#""x\ny""#, Kind::EndOfFile)]
    {
        let storage = TokenStorage::default();
        let mut scanner = storage.scanner(source);
        assert_eq!(scanner.scan(), Kind::StringLiteral);
        assert_eq!(scanner.token_value(), "x\ny");
        scanner.reset_token_state(scanner.token_end());
        assert_eq!(scanner.scan(), terminator);
        let end = scanner.token_end();
        let saved = scanner.mark();
        scanner.scan();
        scanner.rewind(saved);
        assert_eq!(scanner.token(), terminator);
        assert_eq!(scanner.token_end(), end);
        assert_eq!(scanner.token_value(), "");
    }
}
