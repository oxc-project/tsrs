use tsrs_ast::NodeHandle as _;
use tsrs_ast::{
    FlowFlags, FlowList, FlowNode, IdentifierSource, Kind, NodeData, NodeDataTag, NodeFactory,
};
use tsrs_core::{OwnedCell, TextRange, alloc_str};

#[test]
fn creation_hook_sees_the_complete_source_identifier() {
    use std::rc::Rc;
    use tsrs_ast::{NodeFactoryHooks, NodeFlags};

    let db = &tsrs_ast::FileStorage::new(8192);
    let flags = NodeFlags::AwaitContext | NodeFlags::ThisNodeHasError;
    for source in ["name", r"n\u0061me"] {
        let loc = TextRange::new(0, source.len() as u32);
        let seen = Rc::new(std::cell::Cell::new(false));
        let created = Rc::clone(&seen);
        let factory = NodeFactory::new(
            db,
            NodeFactoryHooks {
                on_create: Some(Rc::new(move |node| {
                    assert_eq!(node.flags(), flags);
                    assert_eq!(node.loc(), loc);
                    assert_eq!(node.as_identifier().text(), "name");
                    created.set(true);
                })),
                ..Default::default()
            },
        );
        let text = if source.len() == 4 { source } else { "name" };
        factory.new_source_identifier_with_flags(
            text,
            IdentifierSource::new(db, source),
            loc,
            flags,
        );
        assert!(seen.get());
    }
}

#[test]
fn changing_parents_preserves_both_tags_and_the_comma_marker() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let first = factory.new_identifier("first");
    let second = factory.new_identifier("second");
    // Both the ninth kind bit and the eighth data tag bit are set.
    let child = factory.new_jsdoc_text(&[]);
    assert!(child.parent().is_none());
    child.set_parent(Some(first));
    child.mark_trailing_comma();
    assert_eq!(child.parent().unwrap().kind(), Kind::Identifier);
    assert_eq!(child.parent(), Some(first));
    for parent in [Some(second), None, Some(first)] {
        child.set_parent(parent);
        assert_eq!(child.parent(), parent);
        assert_eq!(child.kind(), Kind::JSDocText);
        assert_eq!(child.data_tag(), NodeDataTag::JSDocText);
        assert!(child.has_trailing_comma_marker());
    }
}

#[test]
fn source_names_keep_the_original_slice_across_flow_changes() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    for len in [0, 1, 2, 62, 63, 64, 4095, 4096, 131_071, 131_072] {
        let source = alloc_str(db, &format!(" {}{}", "ü".repeat(len / 2), "x".repeat(len % 2)));
        let name = &source[1..];
        let descriptor = IdentifierSource::new(db, source);
        let node =
            factory.new_source_identifier(name, descriptor, TextRange::new(1, source.len() as u32));
        let NodeData::Identifier(view) = node.data() else {
            panic!("expected identifier data");
        };
        let cloned = node.clone_node(&factory);
        assert!(std::ptr::eq(cloned.text(), name));
        node.mark_trailing_comma();
        let flow = || tsrs_ast::store(db, FlowNode::new(FlowFlags::Start, None, None));
        let first = flow();
        let second = flow();
        for link in [None, Some(first), Some(second), None, Some(second), Some(first), None] {
            node.set_flow_node(link);
            assert!(node.has_trailing_comma_marker());
            assert_eq!(node.flow_node(), link);
            assert!(std::ptr::eq(node.as_identifier().text(), name));
            assert_eq!(node.as_identifier().text_len(), len);
            assert!(std::ptr::eq(view.text(), name));
            assert_eq!(view.text_len(), len);
        }
        if len > 131_071 {
            node.set_loc(db, TextRange::new(0, 0));
            assert!(std::ptr::eq(node.as_identifier().text(), name));
        }
    }
    let escaped = factory.new_source_identifier(
        "x",
        IdentifierSource::new(db, "abcdef"),
        TextRange::new(0, 6),
    );
    escaped.set_loc(db, TextRange::new(1, 2));
    assert_eq!(escaped.as_identifier().text(), "x");
    assert_eq!(factory.new_token(Kind::Identifier).as_identifier().text(), "");
}

#[test]
#[should_panic(expected = "cannot change")]
fn long_source_name_keeps_a_fixed_end() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let source = alloc_str(db, &"x".repeat(4096));
    let factory = NodeFactory::fresh(db);
    let node = factory.new_source_identifier(
        source,
        IdentifierSource::new(db, source),
        TextRange::new(0, 4096),
    );
    node.set_loc(db, TextRange::new(0, 1));
}

#[test]
fn flow_links_keep_their_types_when_marked_shared() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let start = tsrs_ast::store(db, FlowNode::new(FlowFlags::Start, None, None));
    let condition = tsrs_ast::store(db, FlowNode::new(FlowFlags::TrueCondition, None, Some(start)));
    let label = tsrs_ast::store(db, FlowNode::new(FlowFlags::BranchLabel, None, None));
    let list = tsrs_ast::store(db, FlowList { flow: condition, next: OwnedCell::new(None) });
    label.set_antecedents(Some(list));
    label.flags.set(label.flags() | FlowFlags::Shared);
    condition.flags.set(condition.flags() | FlowFlags::Shared);
    assert_eq!(label.antecedents(), Some(list));
    assert!(label.antecedent().is_none());
    assert_eq!(condition.antecedent(), Some(start));
    assert!(condition.antecedents().is_none());
    // Even a mistaken change to the public label bit cannot reinterpret a handle.
    label.flags.set(FlowFlags::Shared);
    condition.flags.set(FlowFlags::LoopLabel);
    assert_eq!(label.antecedents(), Some(list));
    assert!(label.antecedent().is_none());
    assert_eq!(condition.antecedent(), Some(start));
    assert!(condition.antecedents().is_none());
    label.flags.set(FlowFlags::BranchLabel);
    label.set_antecedents(None);
    assert!(label.antecedents().is_none());
}
