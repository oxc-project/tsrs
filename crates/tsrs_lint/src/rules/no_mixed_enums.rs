//! Port of tsgolint's `internal/rules/no_mixed_enums/no_mixed_enums.go`.

use tsrs_ast::{self as ast, Kind, Node, SymbolFlags};
use tsrs_checker::TypeFlags;
use tsrs_core::P;

use crate::protocol::RuleMessage;
use crate::rule::{Listener, Rule, RuleContext};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AllowedType {
    Number,
    String,
    Unknown,
}

fn get_member_type(context: &mut RuleContext<'_>, node: P<Node>) -> AllowedType {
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

fn get_allowed_type_for_node(context: &mut RuleContext<'_>, node: P<Node>) -> AllowedType {
    if context.checker.get_type_at_location(node).flags().intersects(TypeFlags::StringLike) {
        AllowedType::String
    } else {
        AllowedType::Number
    }
}

fn get_type_from_imported(context: &mut RuleContext<'_>, imported: P<Node>) -> Option<AllowedType> {
    let declaration =
        context.checker.get_type_at_location(imported).symbol()?.value_declaration()?;
    if !ast::is_enum_declaration(declaration) {
        return None;
    }
    let &first_member = declaration.members().first()?;
    Some(get_allowed_type_for_node(context, first_member))
}

fn get_desired_type_for_definition(context: &mut RuleContext<'_>, node: P<Node>) -> AllowedType {
    let name = node.name().expect("enum name");
    let mut current = node.parent();
    while let Some(container) = current {
        current = container.parent();
        let Some(local) = container.locals().and_then(|locals| locals.lookup(name.text())) else {
            continue;
        };
        if !local.flags().intersects(SymbolFlags::Alias) {
            continue;
        }
        for &declaration in local.declarations() {
            if matches!(
                declaration.kind(),
                Kind::ImportClause
                    | Kind::ImportSpecifier
                    | Kind::NamespaceImport
                    | Kind::ImportEqualsDeclaration
            ) && let Some(type_from_imported) = get_type_from_imported(context, declaration)
            {
                return type_from_imported;
            }
        }
    }

    let earlier_member = context.checker.get_symbol_at_location_exported(name).and_then(|symbol| {
        symbol
            .declarations()
            .iter()
            .find(|&&declaration| {
                ast::is_enum_declaration(declaration)
                    && ast::get_source_file_of_node(declaration) == Some(context.source_file)
                    && declaration.pos() < node.pos()
                    && !declaration.members().is_empty()
            })
            .map(|declaration| declaration.members()[0])
    });
    get_member_type(context, earlier_member.unwrap_or(node.members()[0]))
}

pub struct NoMixedEnums;

impl Rule for NoMixedEnums {
    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::EnumDeclaration)
    }

    fn visit(&mut self, _: Listener, node: P<Node>, context: &mut RuleContext<'_>) {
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
