use tsrs_ast::{Kind, NodeFactory};
use tsrs_core::{arena::Region, ptr::allocated_here};
use tsrs_pseudochecker::{PseudoTypeKind, new_pseudo_checker, pseudo_type_undefined};

#[test]
fn nested_types_and_their_lists_survive_an_unrelated_emit_scope() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let annotation = factory.new_keyword_type_node(Kind::NumberKeyword);
    let node = factory.new_variable_declaration(
        factory.new_identifier("value"),
        None,
        Some(annotation),
        None,
    );
    let checker = new_pseudo_checker(true);
    let union = {
        let scratch = Region::new_scratch(4096);
        let _entered = scratch.enter_scratch();
        let direct = checker.get_type_of_declaration(node).unwrap();
        let union = checker.new_pseudo_type_union(&[direct, pseudo_type_undefined()]);
        assert!(!allocated_here(direct));
        assert!(!allocated_here(union));
        union
    };
    let types = union.as_pseudo_type_union().types();
    assert_eq!(types.len(), 2);
    assert_eq!(types[0].as_pseudo_type_direct().type_node, annotation);
    assert_eq!(types[1].kind, PseudoTypeKind::Undefined);
}

#[test]
fn unions_keep_the_shorter_lived_input_borrow() {
    let outer = new_pseudo_checker(false);
    let first = outer.new_pseudo_type_union(&[pseudo_type_undefined()]);
    {
        let inner = new_pseudo_checker(true);
        let second = inner.new_pseudo_type_union(&[first]);
        let both = outer.new_pseudo_type_union(&[first, second]);
        assert_eq!(both.as_pseudo_type_union().types(), [first, second]);
        assert_eq!(second.as_pseudo_type_union().types(), [first]);
    }
    let later = outer.new_pseudo_type_union(&[first]);
    assert_eq!(later.as_pseudo_type_union().types()[0], first);
}
