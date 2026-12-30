use std::rc::Rc;

use tsrs_ast::*;
use tsrs_core::undefined_text_range;

use tsrs_core::{P, TextRange, alloc_slice};

fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("")
}

#[test]
fn visit_each_child_required_child() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let cases: [(&str, P<Node>, Kind, NodeVisitorHooks); 5] = [
        (
            "node",
            factory.new_expression_statement(factory.new_identifier("x")),
            Kind::Identifier,
            NodeVisitorHooks::default(),
        ),
        (
            "embedded statement",
            factory.new_if_statement(
                factory.new_identifier("x"),
                factory.new_empty_statement(),
                None,
            ),
            Kind::EmptyStatement,
            NodeVisitorHooks::default(),
        ),
        (
            "raw list",
            factory.new_syntax_list(alloc_slice(db, &[factory.new_identifier("x")])),
            Kind::Identifier,
            NodeVisitorHooks::default(),
        ),
        (
            "hook",
            factory.new_expression_statement(factory.new_identifier("x")),
            Kind::Unknown,
            NodeVisitorHooks { visit_node: Some(Rc::new(|_, _| None)), ..Default::default() },
        ),
        (
            "list hook",
            factory.new_block(factory.new_node_list(Vec::new()), false),
            Kind::Unknown,
            NodeVisitorHooks { visit_nodes: Some(Rc::new(|_, _| None)), ..Default::default() },
        ),
    ];
    for (name, node, kind, hooks) in cases {
        let mut visitor = new_node_visitor(
            db,
            Some(Rc::new(
                move |_: &mut NodeVisitor, node: P<Node>| {
                    if node.kind() == kind { None } else { Some(node) }
                },
            )),
            Some(factory.clone()),
            hooks,
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            visitor.visit_each_child(Some(node));
        }));
        let payload = result.expect_err(name);
        assert_eq!(panic_message(&*payload), "Visitor returned nil for a required child", "{name}");
    }
}

// The transformation may borrow a checker or another local input.
// Only the new syntax needs to live for the rest of the graph.
#[test]
fn visitor_can_release_its_captures_before_the_output() {
    let db = &tsrs_ast::FileStorage::new(8192);
    let factory = NodeFactory::fresh(db);
    let original = factory.new_return_statement(Some(factory.new_identifier("before")));
    let updated = {
        let replacement = String::from("after");
        let mut visitor = new_node_visitor(
            db,
            Some(Rc::new(|visitor, node| {
                assert_eq!(node.kind(), Kind::Identifier);
                let name = visitor.factory.alloc_text(&replacement);
                Some(visitor.factory.new_identifier(name))
            })),
            Some(factory),
            ScopedNodeVisitorHooks::default(),
        );
        visitor.visit_each_child(Some(original)).unwrap()
    };
    assert_eq!(original.as_return_statement().expression().unwrap().text(), "before");
    assert_eq!(updated.as_return_statement().expression().unwrap().text(), "after");
}

#[test]
fn visit_each_child_elision() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let node = factory.new_return_statement(Some(factory.new_identifier("x")));
    let mut visitor = new_node_visitor(
        db,
        Some(Rc::new(|_: &mut NodeVisitor, _: P<Node>| None)),
        Some(factory.clone()),
        NodeVisitorHooks::default(),
    );
    assert!(
        visitor.visit_each_child(Some(node)).unwrap().as_return_statement().expression().is_none()
    );
    let block = factory.new_block(factory.new_node_list(vec![node]), false);
    assert_eq!(
        visitor.visit_each_child(Some(block)).unwrap().as_block().statements().nodes().len(),
        0
    );
}

#[test]
fn borrowed_visitor_flattens_and_removes_children_with_one_stack_borrow() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let first = f.new_empty_statement();
    let second = f.new_return_statement(None);
    let third = f.new_expression_statement(f.new_identifier("x"));
    let block = f.new_block(f.new_node_list(vec![first, second, third]), false);
    let pair = f.new_syntax_list(alloc_slice(db, &[second, first]));
    let mut visited = Vec::new();
    let result = block.visit_each_child(&mut BorrowedVisitor {
        factory: &f,
        visit: &mut |node| {
            visited.push(node);
            if node == second {
                Some(pair)
            } else if node == third {
                None
            } else {
                Some(node)
            }
        },
    });
    assert_eq!(visited, [first, second, third]);
    assert_eq!(block.as_block().statements().nodes(), &[first, second, third]);
    assert_eq!(result.as_block().statements().nodes(), &[first, second, first]);
}

// deepclone_test.go:18
fn get_children<'db>(db: tsrs_ast::Db<'db>, node: P<'db, Node<'db>>) -> Vec<P<'db, Node<'db>>> {
    let mut children = Vec::new();
    node.visit_each_child(&mut BorrowedVisitor {
        factory: &NodeFactory::fresh(db),
        visit: &mut |child| {
            children.push(child);
            Some(child)
        },
    });
    children
}

// deepclone_test.go:79 TestVisitEachChildJSDocParameterTagOrder
#[test]
fn visit_each_child_jsdoc_parameter_tag_order() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    for is_name_first in [false, true] {
        let tag_name = factory.new_identifier("param");
        let name = factory.new_identifier("x");
        let type_expression =
            factory.new_jsdoc_type_expression(factory.new_keyword_type_node(Kind::StringKeyword));
        let tag = factory.new_jsdoc_parameter_or_property_tag(
            Kind::JSDocParameterTag,
            tag_name,
            name,
            false,
            Some(type_expression),
            is_name_first,
            None,
        );
        let mut for_each_child_order = Vec::new();
        tag.for_each_child(&mut |child| {
            for_each_child_order.push(child);
            false
        });
        let expected = if is_name_first {
            vec![tag_name, name, type_expression]
        } else {
            vec![tag_name, type_expression, name]
        };
        assert_eq!(for_each_child_order, expected);
        assert_eq!(get_children(db, tag), expected);
    }
}

#[test]
fn deep_clone_reparse_copies_subtree_and_sets_parents() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let left = f.new_identifier("a");
    left.set_loc(db, TextRange::new(0, 1));
    let right = f.new_identifier("b");
    right.set_loc(db, TextRange::new(2, 3));
    let name = f.new_qualified_name(left, right);
    name.set_loc(db, TextRange::new(0, 3));

    let clone = f.deep_clone_reparse(Some(name)).unwrap();
    assert_ne!(clone, name);
    assert_eq!(clone.loc(), name.loc());
    assert!(clone.flags().intersects(NodeFlags::Reparsed));
    let q = clone.as_qualified_name();
    assert!(q.left != left && q.right != right);
    assert_eq!(q.left.text(), "a");
    assert_eq!(q.left.parent(), Some(clone));

    let synthetic = f.deep_clone_node(Some(name)).unwrap();
    assert_eq!(synthetic.loc(), undefined_text_range());
    assert_eq!(synthetic.as_qualified_name().right.loc(), undefined_text_range());
}

#[test]
fn reparse_cloner_clones_repeatedly() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = NodeFactory::fresh(db);
    let mut cloner = f.reparse_cloner();
    let a = f.new_identifier("a");
    let b = f.new_identifier("b");
    let ca = cloner.clone_node(Some(a)).unwrap();
    let cb = cloner.clone_node(Some(b)).unwrap();
    assert!(ca != a && cb != b && ca != cb);
    assert_eq!(ca.text(), "a");
    assert_eq!(cb.text(), "b");
    assert!(cb.flags().intersects(NodeFlags::Reparsed));
    assert!(cloner.clone_modifiers(None).is_none());
}
