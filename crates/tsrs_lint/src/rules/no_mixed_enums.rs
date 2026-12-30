//! Port of tsgolint's `internal/rules/no_mixed_enums/no_mixed_enums.go`.

use tsrs_ast::{self as ast, Kind, Node, SymbolFlags};
use tsrs_checker::TypeFlags;
use tsrs_core::P;

use crate::protocol::RuleMessage;
use crate::rule::{Listener, Rule, ScopedRuleContext};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AllowedType {
    Number,
    String,
    Unknown,
}

fn get_member_type<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
) -> AllowedType {
    let Some(initializer) = node.as_enum_member().initializer() else {
        return AllowedType::Number;
    };
    match initializer.kind() {
        Kind::NumericLiteral => AllowedType::Number,
        Kind::StringLiteral | Kind::NoSubstitutionTemplateLiteral | Kind::TemplateExpression => {
            AllowedType::String
        }
        Kind::BigIntLiteral
        | Kind::TrueKeyword
        | Kind::FalseKeyword
        | Kind::NullKeyword
        | Kind::RegularExpressionLiteral => AllowedType::Unknown,
        _ => get_allowed_type_for_node(context, initializer),
    }
}

fn get_desired_type_for_definition<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
) -> AllowedType {
    let earlier_member = context
        .checker
        .get_symbol_at_location_exported(node.name().expect("enum name"))
        .and_then(|symbol| {
            symbol
                .declarations()
                .iter()
                .take_while(|&&declaration| declaration != node)
                .find(|declaration| {
                    declaration.kind() == Kind::EnumDeclaration && !declaration.members().is_empty()
                })
                .map(|declaration| declaration.members()[0])
        });
    get_member_type(context, earlier_member.unwrap_or(node.members()[0]))
}

pub struct NoMixedEnums;

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for NoMixedEnums {
    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::EnumDeclaration)
    }

    fn visit(
        &mut self,
        _: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        if node.members().is_empty() {
            return;
        }
        let desired_type = get_desired_type_for_definition(context, node);
        if desired_type == AllowedType::Unknown {
            return;
        }
        for &member in node.members() {
            let current_type = get_member_type(context, member);
            if current_type == AllowedType::Unknown {
                return;
            }
            if current_type != desired_type {
                context.report_node(
                    member.as_enum_member().initializer().map_or(member, ast::skip_parentheses),
                    RuleMessage {
                        id: "mixed".into(),
                        description: "Mixing number and string enums can be confusing.".into(),
                        ..Default::default()
                    },
                );
                return;
            }
        }
    }
}
