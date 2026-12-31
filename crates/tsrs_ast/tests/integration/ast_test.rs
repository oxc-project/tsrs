use tsrs_ast::*;

use std::rc::Rc;

use tsrs_core::{P, TextRange};

fn set_parents<'db>(node: P<'db, Node<'db>>) {
    node.for_each_child(&mut |child| {
        child.set_parent(Some(node));
        set_parents(child);
        false
    });
}

fn children<'db>(node: P<'db, Node<'db>>) -> Vec<P<'db, Node<'db>>> {
    node.iter_children()
}

#[test]
fn source_metadata_survives_the_region_that_populated_it() {
    use std::sync::Arc;
    use tsrs_core::arena::Region;

    let mapping = {
        let db = &tsrs_ast::FileStorage::new(8192);
        let owner = Region::new(4096);
        let _scope = owner.enter();
        let factory = NodeFactory::fresh(db);
        let root = factory.new_source_file(
            SourceFileParseOptions { file_name: "/input.ts".into(), ..Default::default() },
            "𝑥\na",
            factory.new_node_list(vec![]),
            factory.new_token(Kind::EndOfFile),
        );
        let file = root.as_source_file();
        let (previous, mapping) = {
            let temporary = Region::new(4096);
            let _temporary = temporary.enter();
            let map = tsrs_spanmap::new(&[tsrs_spanmap::Segment {
                virtual_start: 5,
                virtual_end: 6,
                original_start: 1,
                original_end: 2,
                kind: tsrs_spanmap::Kind::VERBATIM,
                features: tsrs_spanmap::Feature::All,
            }]);
            let mapping = Arc::downgrade(&map);
            file.set_content_mapper_info(ContentMapperSourceFileInfo {
                content_mapper: "mapper".into(),
                original_text: "<a>".into(),
                virtual_file_name: "/input.tsx".into(),
                span_map: Some(map),
                diagnostic_directives: vec![MappedDiagnosticDirective {
                    source: "mapper".into(),
                    unused_message_text: "unused".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let range = CommentRange {
                text_range: TextRange::new(0, 4),
                kind: Kind::SingleLineCommentTrivia,
                has_trailing_new_line: true,
            };
            file.set_source_comments(
                vec![Pragma {
                    name: "ts-check".into(),
                    comment_range: range,
                    args: rustc_hash::FxHashMap::default(),
                }],
                &[CommentDirective { loc: range.text_range, kind: CommentDirectiveKind::Ignore }],
            );
            file.set_check_js_directive(CheckJsDirective { enabled: true, range });
            assert_eq!(file.get_position_map().utf8_to_utf16(5), 3);
            assert_eq!(file.ecma_line_map(), &[0, 5]);
            (temporary.weak(), mapping)
        };
        assert!(previous.upgrade().is_none());
        let copy = root.clone_node(&factory);
        assert!(file.check_js_directive().unwrap().enabled);
        for source in [file, copy.as_source_file()] {
            assert_eq!(source.original_text(), "<a>");
            assert_eq!(source.virtual_file_name(), "/input.tsx");
            assert_eq!(source.diagnostic_directives()[0].unused_message_text, "unused");
            assert_eq!(source.comment_directives()[0].kind, CommentDirectiveKind::Ignore);
            assert!(get_pragma_from_source_file(Some(source), "ts-check").is_some());
            assert_eq!(source.ecma_line_map(), &[0, 5]);
            assert_eq!(source.get_position_map().utf16_to_utf8(3), 5);
            assert_eq!(source.span_map().unwrap().virtual_to_original_position_exact(5), (1, true));
        }
        assert!(mapping.upgrade().is_some());
        mapping
    };
    assert!(mapping.upgrade().is_none());
}

#[test]
fn optional_fields_follow_the_graph_across_scratch_release() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let scratch = tsrs_core::arena::Region::new_scratch(4096);
    let scope = scratch.enter_scratch();
    let f = NodeFactory::fresh(db);
    let name = f.new_identifier("x");
    let token = f.new_token(Kind::QuestionDotToken);
    let dots = f.new_token(Kind::DotDotDotToken);
    let args = f.new_node_list(vec![]);
    let types = f.new_node_list(vec![name]);
    let count = f.node_count();
    let (call, parameter, binding) = {
        let _escape = tsrs_core::arena::escape_scratch().unwrap();
        let before = tsrs_core::ptr::arena_used_bytes();
        let call = f.new_call_expression(name, Some(token), Some(types), args, NodeFlags::None);
        let parameter = f.new_parameter_declaration(None, Some(dots), name, None, None, Some(name));
        let binding = f.new_binding_element(None, Some(name), Some(name), Some(name));
        assert_eq!(tsrs_core::ptr::arena_used_bytes(), before);
        (call, parameter, binding)
    };
    drop(scope);
    drop(scratch);
    assert_eq!(f.node_count(), count + 3);
    assert_eq!(call.as_call_expression().question_dot_token(), Some(token));
    assert_eq!(call.as_call_expression().type_arguments(), Some(types));
    assert_eq!(parameter.as_parameter_declaration().dot_dot_dot_token(), Some(dots));
    assert_eq!(parameter.as_parameter_declaration().initializer(), Some(name));
    assert_eq!(binding.as_binding_element().property_name(), Some(name));
    assert_eq!(binding.as_binding_element().initializer(), Some(name));
    let plain = f.new_call_expression(name, None, None, args, NodeFlags::None);
    assert!(plain.as_call_expression().question_dot_token().is_none());
    assert!(plain.as_call_expression().type_arguments().is_none());
    let new_expr = f.new_new_expression(name, Some(types), None);
    assert_eq!(new_expr.as_new_expression().type_arguments(), Some(types));
}

#[test]
fn build_walk_and_cast() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let a = f.new_identifier("a");
    let plus = f.new_token(Kind::PlusToken);
    let b = f.new_identifier("b");
    let bin = f.new_binary_expression(None, a, None, plus, b);
    let stmt = f.new_expression_statement(bin);
    let list = f.new_node_list(vec![stmt]);
    let block = f.new_block(list, false);
    set_parents(block);

    assert_eq!(f.node_count(), 6);
    assert!(is_binary_expression(bin));
    assert!(!is_identifier(bin));
    assert_eq!(children(bin), vec![a, plus, b]);
    assert_eq!(children(block), vec![stmt]);
    assert_eq!(bin.as_binary_expression().left(), a);
    assert_eq!(bin.as_binary_expression().operator_token.kind(), Kind::PlusToken);
    assert_eq!(stmt.expression(), Some(bin));
    assert_eq!(block.statements(), &[stmt]);
    assert_eq!(a.text(), "a");
    assert_eq!(a.parent(), Some(bin));
    assert_eq!(bin.parent(), Some(stmt));
    assert_eq!(stmt.parent(), Some(block));
    assert!(block.contains(Some(a)));
    assert!(block.locals_container_data().is_some());
    assert!(bin.declaration_data().is_some());
    assert!(a.has_flow_node_data());
    assert!(plus.declaration_data().is_none());
    assert_eq!(a.loc(), TextRange::synthetic());

    // Stopping early propagates true.
    let mut seen = 0;
    assert!(bin.for_each_child(&mut |_| {
        seen += 1;
        seen == 2
    }));
    assert_eq!(seen, 2);
}

#[test]
fn token_factory_uses_canonical_payloads() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);

    let identifier = f.new_token(Kind::Identifier);
    assert_eq!(identifier.as_identifier().text(), "");
    assert!(identifier.has_flow_node_data());

    let literal = f.new_token(Kind::StringLiteral);
    assert_eq!(literal.as_string_literal().text(), "");
    assert!(literal.literal_like_data().is_some());

    let keyword = f.new_token(Kind::NullKeyword);
    assert!(matches!(keyword.data(), NodeData::KeywordExpression(_)));
    assert!(keyword.has_flow_node_data());
    assert!(matches!(keyword.clone_node(&f).data(), NodeData::KeywordExpression(_)));

    let type_keyword = f.new_token(Kind::NumberKeyword);
    assert!(matches!(type_keyword.data(), NodeData::KeywordTypeNode));
    assert!(type_keyword.subtree_facts().contains(SubtreeFacts::ContainsTypeScript));

    assert!(matches!(f.new_token(Kind::PlusToken).data(), NodeData::Token));
    assert_eq!(f.text_count(), 0);
    assert_eq!(f.node_count(), 6);
}

#[test]
fn arrow_function_token() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let parameters = f.new_node_list(vec![]);
    let body = f.new_block(f.new_node_list(vec![]), false);
    let arrow = f.new_arrow_function(None, None, Some(parameters), None, None, None, Some(body));
    let token = arrow.as_arrow_function().equals_greater_than_token.unwrap();
    assert_eq!(token.kind(), Kind::EqualsGreaterThanToken);
    assert_eq!(arrow.clone_node(&f).as_arrow_function().equals_greater_than_token, Some(token));

    let explicit_token = f.new_token(Kind::EqualsGreaterThanToken);
    let explicit = f.new_arrow_function(
        None,
        None,
        Some(parameters),
        None,
        None,
        Some(explicit_token),
        Some(body),
    );
    assert_eq!(explicit.as_arrow_function().equals_greater_than_token, Some(explicit_token));
    let updated = f.update_arrow_function(
        explicit,
        None,
        None,
        Some(parameters),
        None,
        None,
        None,
        Some(body),
    );
    let updated_token = updated.as_arrow_function().equals_greater_than_token.unwrap();
    assert_eq!(updated_token.kind(), Kind::EqualsGreaterThanToken);
}

#[test]
fn clause_node_accessors() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let expression = f.new_identifier("value");
    let statements = f.new_node_list(vec![f.new_break_statement(None)]);
    let case_clause = f.new_case_clause(expression, statements);
    let default_clause = f.new_default_clause(statements);

    assert_eq!(case_clause.expression(), Some(expression));
    for clause in [case_clause, default_clause] {
        assert_eq!(clause.statement_list(), Some(statements));
        assert_eq!(clause.case_or_default_clause_data().unwrap().statements, statements);
        let mut children = Vec::new();
        clause.for_each_child(&mut |child| {
            children.push(child);
            false
        });
        if clause.kind() == Kind::CaseClause {
            assert_eq!(children, vec![expression, statements.nodes()[0]]);
        } else {
            assert_eq!(children, statements.nodes());
        }
        let clone = clause.clone_node(&f);
        assert_eq!(clone.kind(), clause.kind());
        if clause.kind() == Kind::CaseClause {
            assert_eq!(clone.expression(), Some(expression));
        }
        assert_eq!(clone.statement_list(), Some(statements));
    }
}

#[test]
fn factory_kind_parameters_reject_noncanonical_kinds() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let leaf = f.new_identifier("name");
    let list = f.new_node_list(vec![]);

    for kind in [Kind::ForInStatement, Kind::ForOfStatement] {
        f.new_for_in_or_of_statement(kind, None, leaf, leaf, leaf).as_for_in_or_of_statement();
    }
    for kind in [Kind::ArrayBindingPattern, Kind::ObjectBindingPattern] {
        f.new_binding_pattern(kind, list).as_binding_pattern();
    }
    for kind in [
        Kind::FalseKeyword,
        Kind::ImportKeyword,
        Kind::NullKeyword,
        Kind::SuperKeyword,
        Kind::ThisKeyword,
        Kind::TrueKeyword,
    ] {
        f.new_keyword_expression(kind).as_keyword_expression();
    }
    for kind in [
        Kind::VoidKeyword,
        Kind::AnyKeyword,
        Kind::BooleanKeyword,
        Kind::IntrinsicKeyword,
        Kind::NeverKeyword,
        Kind::NumberKeyword,
        Kind::ObjectKeyword,
        Kind::StringKeyword,
        Kind::SymbolKeyword,
        Kind::UndefinedKeyword,
        Kind::UnknownKeyword,
        Kind::BigIntKeyword,
    ] {
        f.new_keyword_type_node(kind).as_keyword_type_node();
    }
    for kind in [Kind::JSDocParameterTag, Kind::JSDocPropertyTag] {
        f.new_jsdoc_parameter_or_property_tag(kind, leaf, leaf, false, None, false, None)
            .as_jsdoc_parameter_or_property_tag();
    }

    let rejects = |make: &dyn Fn()| {
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(make)).is_err());
    };
    let before_invalid = f.node_count();
    rejects(&|| {
        f.new_for_in_or_of_statement(Kind::FunctionDeclaration, None, leaf, leaf, leaf);
    });
    rejects(&|| {
        f.new_binding_pattern(Kind::FunctionDeclaration, list);
    });
    rejects(&|| {
        f.new_keyword_expression(Kind::FunctionDeclaration);
    });
    rejects(&|| {
        f.new_keyword_type_node(Kind::FunctionDeclaration);
    });
    rejects(&|| {
        f.new_jsdoc_parameter_or_property_tag(
            Kind::FunctionDeclaration,
            leaf,
            leaf,
            false,
            None,
            false,
            None,
        );
    });
    rejects(&|| {
        f.new_token(Kind::FunctionDeclaration);
    });
    rejects(&|| {
        f.new_token(Kind::Count);
    });
    assert_eq!(f.node_count(), before_invalid);

    f.new_token(Kind::Unknown).as_token();
    f.new_token(Kind::PlusToken).as_token();
    rejects(&|| {
        f.new_token(Kind::Identifier).as_token();
    });
    rejects(&|| {
        f.new_identifier("other").as_string_literal();
    });

    assert_eq!(tsrs_ast::ast::NodeAlloc::<Identifier>::HEADER_OFFSET, 0);
    assert_eq!(tsrs_ast::ast::NodeAlloc::<SourceFile>::HEADER_OFFSET, 0);
    assert_eq!(tsrs_ast::ast::NodeAlloc::<FlowSwitchClauseData>::HEADER_OFFSET, 0);
    assert_eq!(tsrs_ast::ast::NodeAlloc::<FlowReduceLabelData>::HEADER_OFFSET, 0);
}

#[test]
#[should_panic(expected = "as_binary_expression called on")]
fn cast_mismatch_panics() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let a = f.new_identifier("a");
    a.as_binary_expression();
}

#[test]
fn source_file_back_pointer() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let seen = Rc::new(std::cell::Cell::new(None));
    let created = Rc::clone(&seen);
    let f = NodeFactory::new(
        db,
        NodeFactoryHooks {
            on_create: Some(Rc::new(move |node| {
                if node.kind() == Kind::SourceFile {
                    let file = node.as_source_file_p();
                    assert_eq!(file.as_node(), node);
                    assert!(std::ptr::eq(file.get(), node.as_source_file()));
                    created.set(Some(file));
                }
            })),
            ..Default::default()
        },
    );
    let stmt = f.new_empty_statement();
    let statements = f.new_node_list(vec![stmt]);
    let eof = f.new_token(Kind::EndOfFile);
    let opts = SourceFileParseOptions { file_name: "/a.ts".to_string(), ..Default::default() };
    let node = f.new_source_file(opts, ";", statements, eof);
    set_parents(node);
    let file = node.as_source_file();
    assert_eq!(file.as_node(), node);
    assert_eq!(seen.get(), Some(file.as_p()));
    assert_eq!(file.file_name(), "/a.ts");
    assert_eq!(file.text(), ";");
    assert_eq!(node.statements(), &[stmt]);
    assert_eq!(children(node), vec![stmt, eof]);
    assert_eq!(get_source_file_of_node(stmt).map(|f| f.as_node()), Some(node));
    file.symbol_count.set(3);
    assert_eq!(file.symbol_count(), 3);
    assert!(node.declaration_data().is_some());
    assert!(is_locals_container(node));
}

#[test]
fn reparser_mutations() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let name = f.new_identifier("x");
    let decl = f.new_variable_declaration(name, None, None, None);
    assert_eq!(decl.type_node(), None);
    let t = f.new_keyword_type_node(Kind::NumberKeyword);
    decl.as_mutable().set_type(Some(t));
    assert_eq!(decl.type_node(), Some(t));
    assert_eq!(decl.as_variable_declaration().type_(), Some(t));
    assert_eq!(children(decl), vec![name, t]);

    let m = f.new_modifier(Kind::ExportKeyword);
    decl.set_modifiers(None);
    let stmt_list = f.new_node_list(vec![decl]);
    let list = f.new_variable_declaration_list(stmt_list, NodeFlags::Const);
    assert!(list.flags().contains(NodeFlags::Const));
    let mods = f.new_modifier_list(vec![m]);
    let var_stmt = f.new_variable_statement(None, list);
    var_stmt.set_modifiers(Some(mods));
    assert_eq!(var_stmt.modifier_flags(), ModifierFlags::Export);
    assert_eq!(children(var_stmt), vec![m, list]);
}

#[test]
fn clone_and_visit_each_child() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let a = f.new_identifier("a");
    let plus = f.new_token(Kind::PlusToken);
    let b = f.new_identifier("b");
    let bin = f.new_binary_expression(None, a, None, plus, b);
    bin.set_loc(db, TextRange::new(3, 8));

    let copy = bin.clone_node(&f);
    assert_ne!(copy, bin);
    assert_eq!(copy.loc(), bin.loc());
    assert_eq!(copy.as_binary_expression().left(), a);

    // Identity visitor: nothing changes.
    let mut v = new_node_visitor(
        db,
        Some(Rc::new(|_: &mut NodeVisitor, n: P<Node>| Some(n))),
        None,
        NodeVisitorHooks::default(),
    );
    assert_eq!(v.visit_each_child(Some(bin)), Some(bin));

    // Replacing a child produces an updated node with the original's location.
    let c: P<Node> = v.factory.new_identifier("c");
    let mut v = new_node_visitor(
        db,
        Some(Rc::new(
            move |_: &mut NodeVisitor, n: P<Node>| if n == a { Some(c) } else { Some(n) },
        )),
        Some(f),
        NodeVisitorHooks::default(),
    );
    let updated = v.visit_each_child(Some(bin)).unwrap();
    assert_ne!(updated, bin);
    assert_eq!(updated.loc(), TextRange::new(3, 8));
    assert_eq!(updated.as_binary_expression().left(), c);
    assert_eq!(updated.as_binary_expression().right(), b);
}

#[test]
fn symbol_table_order_and_snapshot() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let table = SymbolTable::new(db);
    let s1 = Symbol::new(db, SymbolFlags::Variable, "b");
    let s2 = Symbol::new(db, SymbolFlags::Function, "a");
    table.set(db, "b", s1);
    table.set(db, "a", s2);
    assert_eq!(table.keys(), vec!["b", "a"]);
    table.for_each(|name, _| {
        if name == "b" {
            table.delete("a");
        }
    });
    assert_eq!(table.len(), 1);
    assert_eq!(table.lookup("b"), Some(s1));
    assert!(!table.has("a"));
    assert!(INTERNAL_SYMBOL_NAME_CALL.starts_with(INTERNAL_SYMBOL_NAME_PREFIX));
    assert_eq!(escape_symbol_name(INTERNAL_SYMBOL_NAME_CALL), "__call");
}

// Regression: a table past the linear-search size keeps insertion order, keeps the original position on
// re-set and finds every remaining name after a delete shifts the hash index (wrong lookups would make the
// binder/checker miss or duplicate members).
#[test]
fn symbol_table_indexed_order_and_delete() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let names: Vec<&str> = (0..20).map(|i| tsrs_core::alloc_str(db, &format!("n{i}"))).collect();
    let syms: Vec<P<Symbol>> =
        names.iter().map(|n| Symbol::new(db, SymbolFlags::Property, n)).collect();
    let table = SymbolTable::with_capacity(db, 2);
    for (n, s) in names.iter().zip(&syms) {
        table.set(db, n, *s);
    }
    table.set(db, names[3], syms[0]);
    table.delete(names[5]);
    table.delete("missing");
    let mut expected: Vec<&str> = names.clone();
    expected.remove(5);
    assert_eq!(table.keys(), expected);
    assert_eq!(table.lookup(names[3]), Some(syms[0]));
    for (i, n) in names.iter().enumerate() {
        match i {
            3 => {}
            5 => assert_eq!(table.lookup(n), None),
            _ => assert_eq!(table.lookup(n), Some(syms[i])),
        }
    }
    let copy = table.clone_table(db);
    copy.set(db, "new", syms[1]);
    assert_eq!(copy.len(), 20);
    assert_eq!(table.len(), 19);
    assert_eq!(copy.lookup(names[19]), Some(syms[19]));
    // Keys that are not their symbol's name ("n3" -> n0, "new" -> n1) survive deletes before them.
    assert_eq!(copy.lookup("new"), Some(syms[1]));
    copy.delete(names[1]);
    copy.delete(names[0]);
    assert_eq!(copy.lookup_entry(names[3]), Some((names[3], syms[0])));
    assert_eq!(copy.keys().last(), Some(&"new"));
    assert_eq!(copy.lookup("new"), Some(syms[1]));
    let small = SymbolTable::new(db);
    small.set(db, "alias", syms[2]);
    small.set(db, names[4], syms[4]);
    small.delete("alias");
    assert_eq!(small.entries(), vec![(names[4], syms[4])]);
}

#[test]
fn symbol_table_long_names_share_the_capped_length() {
    let db = &tsrs_ast::FileStorage::new(8192);

    // Entries store the key length capped at 63: keys longer than that are told apart by hash and text.
    let long = |c: char, n: usize| tsrs_core::alloc_str(db, &format!("{}{c}", "x".repeat(n)));
    let names: Vec<&str> =
        (0..40).map(|i| long(char::from(b'a' + (i % 26) as u8), 63 + i / 26)).collect();
    let syms: Vec<P<Symbol>> =
        names.iter().map(|n| Symbol::new(db, SymbolFlags::Property, n)).collect();
    for count in [5, 40] {
        let table = SymbolTable::new(db);
        for i in 0..count {
            table.set(db, names[i], syms[i]);
        }
        for i in 0..count {
            assert_eq!(table.lookup(names[i]), Some(syms[i]));
        }
        assert_eq!(table.lookup(long('z', 70)), None);
        table.delete(names[1]);
        assert_eq!(table.lookup(names[1]), None);
        assert_eq!(table.lookup(names[count - 1]), Some(syms[count - 1]));
    }
}

#[test]
fn kinds_and_flags() {
    assert_eq!(Kind::FIRST_KEYWORD, Kind::BreakKeyword);
    assert_eq!(Kind::LAST_TOKEN, Kind::SourceKeyword);
    assert_eq!(Kind::from_i16(Kind::Identifier as i16), Kind::Identifier);
    assert!(is_keyword_kind(Kind::ClassKeyword));
    assert!(is_assignment_operator(Kind::PlusEqualsToken));
    assert_eq!(NodeFlags::BlockScoped, NodeFlags::Let | NodeFlags::Const | NodeFlags::Using);
    assert!(SymbolFlags::Value.contains(SymbolFlags::Function));
    assert!(
        !SymbolFlags::FunctionScopedVariableExcludes
            .intersects(SymbolFlags::FunctionScopedVariable)
    );
    if tsrs_core::sharedgraph::COMPILED_IN {
        // Each mutable field can own a fork's overlay changes.
        assert!(std::mem::needs_drop::<Node>());
        assert!(std::mem::size_of::<Node>() > 24);
    } else {
        assert!(!std::mem::needs_drop::<Node>());
        assert_eq!(
            std::mem::size_of::<Node>(),
            if cfg!(target_pointer_width = "64") { 32 } else { 24 }
        );
    }
}

#[test]
fn node_header_keeps_kind_tag_and_parent() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let parent = f.new_keyword_expression(Kind::ThisKeyword);
    let child = f.new_token(Kind::Unknown);
    assert_eq!(
        (child.kind(), child.data_tag(), child.parent()),
        (Kind::Unknown, NodeDataTag::Token, None)
    );
    child.set_parent(Some(parent));
    assert_eq!(
        (child.kind(), child.data_tag(), child.parent()),
        (Kind::Unknown, NodeDataTag::Token, Some(parent))
    );
    assert_eq!(
        (parent.kind(), parent.data_tag()),
        (Kind::ThisKeyword, NodeDataTag::KeywordExpression)
    );
    child.set_parent(None);
    assert_eq!((child.kind(), child.parent()), (Kind::Unknown, None));
}

#[test]
fn changing_a_range_and_a_parent_keeps_both_exact() {
    use tsrs_core::TextPos;
    let db = &tsrs_ast::FileStorage::new(8192);
    let f = NodeFactory::fresh(db);
    let first = f.new_identifier("first");
    let second = f.new_identifier("second");
    let child = f.new_token(Kind::CommaToken);
    let mut parent = Some(first);
    child.set_parent(parent);
    let last = u32::MAX - 1;
    for range in [
        TextRange::new((1 << 21) - 1, (1 << 21) - 1 + 2046),
        TextRange::new(1 << 21, (1 << 21) + 1),
        TextRange::new(0, 2047),
        TextRange::new(last, 0),
        TextRange::new(last, last),
        TextRange::synthetic(),
        TextRange::from_text_pos(TextPos::source(1), TextPos::Synthetic),
        TextRange::from_text_pos(TextPos::Synthetic, TextPos::source(last)),
        TextRange::new(30, 35),
    ] {
        child.set_loc(db, range);
        assert_eq!(child.parent(), parent);
        assert_eq!(child.loc(), range);
        assert_eq!(child.pos(), range.pos());
        assert_eq!(child.end(), range.end());
        let copy = child.clone_node(&f);
        assert_eq!(copy.loc(), range);
        assert_eq!(copy.parent(), None);
        parent = if parent == Some(first) { Some(second) } else { Some(first) };
        child.set_parent(parent);
        assert_eq!(child.parent(), parent);
        assert_eq!(child.loc(), range);
        assert_eq!(copy.loc(), range);
    }
}

#[test]
fn optional_access_keeps_its_token_across_flow_writes() {
    use tsrs_ast::{FlowFlags, FlowNode};
    let db = &tsrs_ast::FileStorage::new(8192);
    let f = NodeFactory::fresh(db);
    let object = f.new_identifier("object");
    let property = f.new_identifier("property");
    let first = tsrs_ast::store(db, FlowNode::new(FlowFlags::Start, None, None));
    let second = tsrs_ast::store(db, FlowNode::new(FlowFlags::Start, None, None));
    for token in [None, Some(f.new_token(Kind::QuestionDotToken))] {
        let flags = if token.is_some() { NodeFlags::OptionalChain } else { NodeFlags::None };
        let named = f.new_property_access_expression(object, token, property, flags);
        let indexed = f.new_element_access_expression(object, token, property, flags);
        for flow in [None, Some(first), Some(second), None] {
            named.set_flow_node(flow);
            assert_eq!(named.flow_node(), flow);
            assert_eq!(named.as_property_access_expression().question_dot_token(), token);
            indexed.set_flow_node(flow);
            assert_eq!(indexed.flow_node(), flow);
            assert_eq!(indexed.as_element_access_expression().question_dot_token(), token);
        }
    }
}

#[test]
fn source_literals_preserve_text_through_moves_clones_and_concurrent_reads() {
    let db = &tsrs_ast::FileStorage::new(8192);
    let f = NodeFactory::fresh(db);
    let source = "  'é🍁'  123";
    let file = IdentifierSource::new(db, source);
    let end = source.find("  123").unwrap();
    let first = f.parsed(TextRange::new(0, end as u32), NodeFlags::None).source_literal(
        file,
        Kind::StringLiteral,
        &source[3..end - 1],
        TokenFlags::SingleQuote,
    );
    let number = f
        .parsed(TextRange::new(end as u32, source.len() as u32), NodeFlags::None)
        .source_literal(file, Kind::NumericLiteral, &source[end + 2..], TokenFlags::None);
    assert_eq!(first.text(), "é🍁");
    assert_eq!(number.text(), "123");
    assert_eq!(first.data_tag(), NodeDataTag::StringLiteral);
    assert_eq!(first.literal_token_flags(), TokenFlags::SingleQuote);
    assert_eq!(number.literal_token_flags(), TokenFlags::None);
    assert_eq!(number.data_tag(), NodeDataTag::NumericLiteral);
    if !tsrs_core::NO_THREADS {
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let readers = [(); 4].map(|()| {
                scope.spawn(|| {
                    barrier.wait();
                    let literal = first.into_ref().as_string_literal();
                    assert_eq!(literal.text(), "é🍁");
                    literal
                })
            });
            for reader in readers {
                assert!(std::ptr::eq(reader.join().unwrap(), first.as_string_literal()));
            }
        });
    }
    let copy = first.clone_node(&f);
    first.as_string_literal().literal_like_node_base.token_flags.set(TokenFlags::None);
    assert_eq!(copy.as_string_literal().token_flags(), TokenFlags::SingleQuote);
    assert_eq!(first.literal_token_flags(), TokenFlags::None);
    assert_eq!(copy.text(), "é🍁");
    number.set_loc(db, TextRange::synthetic());
    assert_eq!(number.text(), "123");
    assert_eq!(number.as_numeric_literal().text(), "123");

    let n = f.parsed(TextRange::new(0, 3), NodeFlags::None).source_literal(
        file,
        Kind::NumericLiteral,
        "100",
        TokenFlags::Scientific,
    );
    assert_eq!(n.text(), "100");
    assert_eq!(n.as_numeric_literal().token_flags(), TokenFlags::Scientific);
    let escaped = f.parsed(TextRange::new(0, end as u32), NodeFlags::None).source_literal(
        file,
        Kind::StringLiteral,
        "λ",
        TokenFlags::UnicodeEscape,
    );
    assert_eq!(escaped.text(), "λ");
    assert_eq!(escaped.as_string_literal().token_flags(), TokenFlags::UnicodeEscape);
}

// A binding does not consume a call's optional token or its type arguments.
#[test]
fn binding_preserves_optional_declaration_fields() {
    let db = &FileStorage::new(8192);
    let f = NodeFactory::fresh(db);
    let name = f.new_identifier("x");
    let dot = f.new_token(Kind::QuestionDotToken);
    let rest = f.new_token(Kind::DotDotDotToken);
    let args = f.new_node_list(vec![name]);
    let call = f.new_call_expression(name, Some(dot), Some(args), args, NodeFlags::OptionalChain);
    let plain = f.new_call_expression(name, None, None, args, NodeFlags::None);
    let parameter = f.new_parameter_declaration(None, Some(rest), name, None, None, Some(plain));
    let binding = f.new_binding_element(None, Some(name), Some(name), Some(plain));
    let bang = f.new_token(Kind::ExclamationToken);
    let variable = f.new_variable_declaration(name, Some(bang), None, None);
    let property = f.new_identifier("imported");
    let specifier = f.new_import_specifier(false, Some(property), name);
    let attributes = f.new_import_attributes(Kind::WithKeyword, f.new_node_list(vec![]), false);
    let module = f.new_string_literal("pkg", TokenFlags::None);
    let import = f.new_import_declaration(None, None, module, Some(attributes));
    let symbol = Symbol::new(db, SymbolFlags::Property, "x");
    for next in [Some(symbol), None, Some(symbol)] {
        for node in [plain, call, parameter, binding, variable, specifier, import] {
            let data = node.declaration_data().unwrap();
            data.set_symbol(next);
            assert_eq!(data.symbol(), next);
        }
        assert_eq!(call.as_call_expression().question_dot_token(), Some(dot));
        assert_eq!(call.as_call_expression().type_arguments(), Some(args));
        assert_eq!(plain.as_call_expression().question_dot_token(), None);
        assert_eq!(plain.as_call_expression().type_arguments(), None);
        assert_eq!(parameter.as_parameter_declaration().dot_dot_dot_token(), Some(rest));
        assert_eq!(parameter.as_parameter_declaration().initializer(), Some(plain));
        assert_eq!(binding.as_binding_element().property_name(), Some(name));
        assert_eq!(binding.as_binding_element().initializer(), Some(plain));
        assert_eq!(variable.as_variable_declaration().exclamation_token(), Some(bang));
        assert_eq!(specifier.as_import_specifier().property_name(), Some(property));
        assert_eq!(import.as_import_declaration().attributes(), Some(attributes));
    }
}

#[test]
fn member_name_and_postfix_survive_modifier_replacement() {
    let db = &FileStorage::new(8192);
    let f = NodeFactory::fresh(db);
    let name = f.new_identifier("member");
    let value = f.new_identifier("value");
    let modifiers = f.new_modifier_list(vec![f.new_token(Kind::ReadonlyKeyword)]);
    let question = f.new_token(Kind::QuestionToken);
    let bang = f.new_token(Kind::ExclamationToken);
    for token in [None, Some(question), Some(bang)] {
        let property = f.new_property_assignment(None, name, token, None, value);
        for next in [Some(modifiers), None] {
            property.set_modifiers(next);
            assert_eq!(property.modifiers(), next);
            assert_eq!(property.name(), Some(name));
            assert_eq!(property.postfix_token(), token);
            assert_eq!(property.as_property_assignment().name(), name);
            let copy = property.clone_node(&f);
            assert_eq!(copy.name(), Some(name));
            assert_eq!(copy.postfix_token(), token);
        }
    }
}

#[test]
fn type_reference_preserves_arguments_and_order() {
    let db = &FileStorage::new(8192);
    let f = NodeFactory::fresh(db);
    let name = f.new_identifier("Item");
    let arg = f.new_identifier("T");
    let empty = f.new_node_list(vec![]);
    let args = f.new_node_list(vec![arg]);
    let plain = f.new_type_reference_node(name, None);
    for list in [None, Some(empty), Some(args)] {
        let reference = f.update_type_reference_node(plain, name, list);
        assert_eq!(plain == reference, list.is_none());
        assert_eq!(reference, f.update_type_reference_node(reference, name, list));
        for node in [reference, reference.clone_node(&f)] {
            assert_eq!(node.as_type_reference_node().type_name(), name);
            assert_eq!(node.as_type_reference_node().type_arguments(), list);
            let children = if list == Some(args) { vec![name, arg] } else { vec![name] };
            assert_eq!(node.iter_children(), children);
        }
    }
}
