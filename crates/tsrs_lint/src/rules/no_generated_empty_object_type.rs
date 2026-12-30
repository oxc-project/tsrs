use tsrs_ast::{Kind, Node};
use tsrs_checker::{Checker, ObjectFlags, SignatureKind, Type, TypeFlags};
use tsrs_core::P;

use crate::protocol::RuleMessage;
use crate::rule::{Listener, Rule, ScopedRuleContext};
use crate::utils::{intersection_type_parts, union_type_parts};

pub struct NoGeneratedEmptyObjectType;

fn is_empty_object_part<'db, 'cx>(
    t: P<'cx, Type<'db, 'cx>>,
    checker: &mut Checker<'db, 'cx>,
) -> bool {
    if !t.flags().intersects(TypeFlags::Object) {
        return false;
    }
    let target = if t.object_flags().intersects(ObjectFlags::Reference) {
        t.target().unwrap_or(t)
    } else {
        t
    };
    !target.object_flags().intersects(ObjectFlags::ClassOrInterface)
        // A mapped type over generic keys, such as `Partial<T["row"]>`,
        // has no members until it is instantiated.
        && !checker.is_generic_mapped_type(t)
        && checker.get_properties_of_type(t).is_empty()
        && checker.get_index_infos_of_type(t).is_empty()
        && checker.get_signatures_of_type(t, SignatureKind::Call).is_empty()
        && checker.get_signatures_of_type(t, SignatureKind::Construct).is_empty()
        // Unresolved mapped types can have no members and accept number,
        // but reject string. Both primitives must be assignable to {}.
        && checker.is_type_assignable_to(checker.number_type, t)
        && checker.is_type_assignable_to(checker.string_type, t)
}

fn is_empty_object_type<'db, 'cx>(
    t: P<'cx, Type<'db, 'cx>>,
    checker: &mut Checker<'db, 'cx>,
) -> bool {
    intersection_type_parts(&t).iter().all(|&part| is_empty_object_part(part, checker))
}

fn is_inside_intersection<'db>(node: P<'db, Node<'db>>) -> bool {
    let mut parent = node.parent();
    while let Some(p) = parent {
        if !matches!(p.kind(), Kind::ParenthesizedType | Kind::UnionType) {
            return p.kind() == Kind::IntersectionType;
        }
        parent = p.parent();
    }
    false
}

fn check_node<'db>(node: P<'db, Node<'db>>, context: &mut ScopedRuleContext<'db, '_, '_>) {
    let ty = context.checker.get_type_at_location(node);
    for &part in union_type_parts(&ty) {
        if is_empty_object_type(part, context.checker) {
            context.report_node(node, RuleMessage {
                id: "noGeneratedEmptyObjectType".into(),
                description: "This type resolves to `{}`, the empty object type. This was likely not intentional.".into(),
                ..Default::default()
            });
            return;
        }
    }
}

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for NoGeneratedEmptyObjectType {
    fn listens_to(&self, listener: Listener) -> bool {
        matches!(listener, Listener::Enter(Kind::IntersectionType | Kind::TypeReference))
    }

    fn visit(
        &mut self,
        _: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        if node.kind() == Kind::TypeReference
            && (node.as_type_reference_node().type_arguments().is_none()
                // Newer typescript-go parses type heritage clauses (`interface ... extends` and
                // `class ... implements`) as `TypeReference` instead of
                // `ExpressionWithTypeArguments`, which tsgolint's listener does not visit.
                || node.parent().is_some_and(|parent| parent.kind() == Kind::HeritageClause))
            || is_inside_intersection(node)
        {
            return;
        }
        check_node(node, context);
    }
}
