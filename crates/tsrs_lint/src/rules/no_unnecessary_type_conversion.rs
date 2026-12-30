//! Port of tsgolint's `internal/rules/no_unnecessary_type_conversion/no_unnecessary_type_conversion.go`.

use tsrs_ast::{self as ast, Kind, Node, SourceFile, SymbolFlags};
use tsrs_checker::{LiteralValue, Type, TypeFlags};
use tsrs_core::P;

use crate::protocol::{Diagnostic, Fix, LabeledRange, Range, RuleMessage, Suggestion};
use crate::rule::{Listener, Rule, ScopedRuleContext, replace_node, trim_node_range};
use crate::utils::{self, union_type_parts};

pub struct NoUnnecessaryTypeConversion;

#[derive(Clone, Copy)]
enum MessageId {
    SuggestRemove,
    SuggestSatisfies,
}

impl MessageId {
    fn message(self) -> RuleMessage {
        let (id, description) = match self {
            Self::SuggestRemove => ("suggestRemove", "Remove the type conversion."),
            Self::SuggestSatisfies => {
                ("suggestSatisfies", "Instead, assert that the value satisfies the primitive type.")
            }
        };
        RuleMessage { id: id.into(), description: description.into(), ..Default::default() }
    }
}

fn find_enclosing_expression_statement_at_start<'db>(
    source_file: P<'db, SourceFile<'db>>,
    node: P<'db, Node<'db>>,
) -> Option<P<'db, Node<'db>>> {
    let start = trim_node_range(source_file, node).pos;
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        if trim_node_range(source_file, parent).pos != start {
            return None;
        }
        if parent.kind() == Kind::ExpressionStatement {
            return Some(parent);
        }
        ancestor = parent.parent();
    }
    None
}

fn statement_ends_without_asi_hazard<'db>(
    source_text: &str,
    mut statement: Option<P<'db, Node<'db>>>,
) -> bool {
    while let Some(stmt) = statement {
        let end = stmt.end().expect_source("parsed lint node") as usize;
        if end > 0 && source_text.as_bytes().get(end - 1) == Some(&b';') {
            return true;
        }
        match stmt.kind() {
            Kind::Block
            | Kind::SwitchStatement
            | Kind::TryStatement
            | Kind::DoStatement
            | Kind::ClassDeclaration
            | Kind::InterfaceDeclaration
            | Kind::EnumDeclaration
            | Kind::ModuleBlock => return true,
            Kind::FunctionDeclaration => return stmt.body().is_some(),
            Kind::ModuleDeclaration => statement = stmt.as_module_declaration().body(),
            Kind::IfStatement => {
                let if_stmt = stmt.as_if_statement();
                statement = Some(if_stmt.else_statement.unwrap_or(if_stmt.then_statement));
            }
            Kind::WhileStatement
            | Kind::ForStatement
            | Kind::ForInStatement
            | Kind::ForOfStatement
            | Kind::WithStatement
            | Kind::LabeledStatement => statement = Some(stmt.statement()),
            _ => return false,
        }
    }
    false
}

fn statement_starts_with_asi_continuation<'db>(
    source_file: P<'db, SourceFile<'db>>,
    statement: P<'db, Node<'db>>,
) -> bool {
    matches!(
        tsrs_scanner::scan_token_at_position(
            source_file,
            statement.pos().expect_source("parsed lint node"),
        ),
        Kind::OpenParenToken
            | Kind::OpenBracketToken
            | Kind::NoSubstitutionTemplateLiteral
            | Kind::TemplateHead
            | Kind::SlashToken
            | Kind::SlashEqualsToken
            | Kind::PlusToken
            | Kind::MinusToken
            | Kind::LessThanToken
    )
}

fn needs_leading_semicolon<'db>(
    source_file: P<'db, SourceFile<'db>>,
    node: P<'db, Node<'db>>,
    replacement: &str,
) -> bool {
    if !matches!(replacement.as_bytes().first(), Some(b'(' | b'[' | b'`' | b'/')) {
        return false;
    }
    let Some(expr_stmt) = find_enclosing_expression_statement_at_start(source_file, node) else {
        return false;
    };
    let Some(parent) = expr_stmt.parent().filter(|parent| parent.can_have_statements()) else {
        return false;
    };
    let stmts = parent.statements();
    let Some(idx) = stmts.iter().position(|&stmt| stmt == expr_stmt) else {
        return false;
    };
    idx > 0 && !statement_ends_without_asi_hazard(source_file.text(), Some(stmts[idx - 1]))
}

fn removing_statement_causes_asi_hazard<'db>(
    source_file: P<'db, SourceFile<'db>>,
    parent: P<'db, Node<'db>>,
    statement: P<'db, Node<'db>>,
) -> bool {
    let stmts = parent.statements();
    let Some(idx) = stmts.iter().position(|&stmt| stmt == statement) else {
        return false;
    };
    idx > 0
        && idx + 1 < stmts.len()
        && !statement_ends_without_asi_hazard(source_file.text(), Some(stmts[idx - 1]))
        && statement_starts_with_asi_continuation(source_file, stmts[idx + 1])
}

fn needs_start_of_statement_or_arrow_parens<'db>(
    source_file: P<'db, SourceFile<'db>>,
    node: P<'db, Node<'db>>,
    inner: P<'db, Node<'db>>,
) -> bool {
    let storage = tsrs_scanner::TokenStorage::default();
    let mut scanner = storage
        .scanner_for_source_file(&source_file, inner.pos().expect_source("parsed lint node"));
    let first_token = scanner.token();
    let statement_start_token = match first_token {
        Kind::AsyncKeyword
            if scanner.scan() == Kind::FunctionKeyword && !scanner.has_preceding_line_break() =>
        {
            Kind::FunctionKeyword
        }
        Kind::AtToken => Kind::ClassKeyword,
        _ => first_token,
    };
    utils::is_start_of_expression_statement_needing_parentheses(
        source_file,
        node,
        statement_start_token,
    ) || utils::is_start_of_arrow_function_body_needing_parentheses(source_file, node, first_token)
}

fn needs_numeric_literal_member_parens<'db>(
    node: P<'db, Node<'db>>,
    inner: P<'db, Node<'db>>,
    code: &str,
) -> bool {
    if inner.kind() != Kind::NumericLiteral
        || code
            .bytes()
            .any(|b| matches!(b, b'.' | b'e' | b'E' | b'x' | b'X' | b'b' | b'B' | b'o' | b'O'))
    {
        return false;
    }
    node.parent().is_some_and(|parent| {
        parent.kind() == Kind::PropertyAccessExpression
            && parent.as_property_access_expression().expression == node
            && parent.as_property_access_expression().question_dot_token().is_none()
    })
}

fn needs_leading_space(source_text: &str, pos: u32, replacement: &str) -> bool {
    let pos = pos as usize;
    let Some(prev_char) = source_text.get(..pos).and_then(|prefix| prefix.chars().next_back())
    else {
        return false;
    };
    let Some(next_char) = replacement.chars().next() else {
        return false;
    };
    if tsrs_scanner::is_identifier_part(u32::from(prev_char))
        && tsrs_scanner::is_identifier_part(u32::from(next_char))
    {
        return true;
    }
    prev_char == '/' && next_char == '/' && (pos < 2 || source_text.as_bytes()[pos - 2] != b'*')
}

fn needs_trailing_space(source_text: &str, end: u32, replacement: &str) -> bool {
    let end = end as usize;
    let Some(last_char) = replacement.chars().next_back() else {
        return false;
    };
    let Some(next_char) = source_text.get(end..).and_then(|suffix| suffix.chars().next()) else {
        return false;
    };
    tsrs_scanner::is_identifier_part(u32::from(last_char))
        && tsrs_scanner::is_identifier_part(u32::from(next_char))
}

fn does_underlying_type_match_flag<'cx>(t: P<'cx, Type<'_, 'cx>>, flag: TypeFlags) -> bool {
    union_type_parts(&t).iter().all(|part| part.flags().intersects(flag))
}

fn is_empty_string_literal<'db>(node: P<'db, Node<'db>>) -> bool {
    let node = ast::skip_parentheses(node);
    node.kind() == Kind::StringLiteral && node.text().is_empty()
}

#[expect(
    clippy::float_cmp,
    reason = "Go tests integer literals by comparing the parsed value with math.Trunc(value)."
)]
fn is_all_number_literal_integers<'cx>(t: P<'cx, Type<'_, 'cx>>) -> bool {
    let parts = union_type_parts(&t);
    !parts.is_empty()
        && parts.iter().all(|part| {
            if !part.flags().intersects(TypeFlags::NumberLiteral) {
                return false;
            }
            let Some(LiteralValue::Number(value)) = part.as_literal_type().value() else {
                return false;
            };
            value.0.trunc() == value.0
                && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value.0)
        })
}

fn is_node_parenthesized<'db>(node: P<'db, Node<'db>>) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind() == Kind::ParenthesizedExpression
            && parent.as_parenthesized_expression().expression() == node
    })
}

fn is_weak_precedence_parent<'db>(node: P<'db, Node<'db>>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        Kind::PostfixUnaryExpression
        | Kind::PrefixUnaryExpression
        | Kind::BinaryExpression
        | Kind::ConditionalExpression
        | Kind::AwaitExpression
        | Kind::NonNullExpression
        | Kind::TypeAssertionExpression
        | Kind::TypeOfExpression
        | Kind::VoidExpression
        | Kind::DeleteExpression => true,
        Kind::PropertyAccessExpression => parent.as_property_access_expression().expression == node,
        Kind::ElementAccessExpression => parent.as_element_access_expression().expression == node,
        Kind::CallExpression | Kind::NewExpression => parent.expression() == Some(node),
        Kind::TaggedTemplateExpression => parent.as_tagged_template_expression().tag == node,
        _ => false,
    }
}

fn get_node_text<'db>(context: &ScopedRuleContext<'db, '_, '_>, node: P<'db, Node<'db>>) -> String {
    let range = trim_node_range(context.source_file, node);
    context.source_file.text()[range.pos as usize..range.end as usize].into()
}

fn build_wrapping_fix<'db>(
    context: &ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    inner: &[P<'db, Node<'db>>],
    primitive: Option<&str>,
) -> Fix {
    let inner_codes: Vec<_> = inner
        .iter()
        .map(|&inner_node| {
            let mut code = get_node_text(context, inner_node);
            if !utils::is_strong_precedence_node(inner_node)
                || (inner_node.kind() == Kind::NewExpression
                    && inner_node.argument_list().is_none())
            {
                code = format!("({code})");
            }
            code
        })
        .collect();

    let mut code = if let Some(primitive) = primitive {
        let mut code = format!("{} satisfies {primitive}", inner_codes[0]);
        if is_weak_precedence_parent(node) && !is_node_parenthesized(node) {
            code = format!("({code})");
        }
        code
    } else {
        let mut code = inner_codes.join("");
        if let &[inner_node] = inner
            && needs_numeric_literal_member_parens(node, inner_node, &code)
        {
            code = format!("({code})");
        }
        code
    };

    if let &[inner_node] = inner
        && !code.starts_with('(')
        && needs_start_of_statement_or_arrow_parens(context.source_file, node, inner_node)
    {
        code = format!("({code})");
    }

    if needs_leading_semicolon(context.source_file, node, &code) {
        code = format!(";{code}");
    }

    let node_range = trim_node_range(context.source_file, node);
    let source_text = context.source_file.text();
    if needs_leading_space(source_text, node_range.pos, &code) {
        code = format!(" {code}");
    }
    if needs_trailing_space(source_text, node_range.end, &code) {
        code.push(' ');
    }

    Fix { text: code, range: node_range }
}

fn build_suggestions<'db>(
    context: &ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    primitive: &str,
    inner: &[P<'db, Node<'db>>],
) -> Vec<Suggestion> {
    vec![
        Suggestion {
            message: MessageId::SuggestRemove.message(),
            fixes: vec![build_wrapping_fix(context, node, inner, None)],
        },
        Suggestion {
            message: MessageId::SuggestSatisfies.message(),
            fixes: vec![build_wrapping_fix(context, node, inner, Some(primitive))],
        },
    ]
}

fn report_conversion<'db, 'cx>(
    context: &mut ScopedRuleContext<'db, 'cx, '_>,
    conversion: Range,
    expression: Range,
    t: P<'cx, Type<'db, 'cx>>,
    suggestions: Vec<Suggestion>,
) {
    let text = context.checker.type_to_string_exported(t);
    context.report_diagnostic(Diagnostic {
        range: Some(conversion),
        message: RuleMessage {
            id: "unnecessaryTypeConversion".into(),
            description:
                "This type conversion does not change the type or value of the expression.".into(),
            ..Default::default()
        },
        labeled_ranges: vec![LabeledRange {
            range: expression,
            label: format!("This expression already has type '{text}'."),
        }],
        suggestions,
        ..Default::default()
    });
}

fn report_with_suggestions<'db, 'cx>(
    context: &mut ScopedRuleContext<'db, 'cx, '_>,
    node: P<'db, Node<'db>>,
    inner: P<'db, Node<'db>>,
    t: P<'cx, Type<'db, 'cx>>,
    conversion: Range,
    primitive: &str,
) {
    let suggestions = if context.options.fix_suggestions {
        build_suggestions(context, node, primitive, &[inner])
    } else {
        Vec::new()
    };
    report_conversion(
        context,
        conversion,
        trim_node_range(context.source_file, inner),
        t,
        suggestions,
    );
}

fn report_binary_plus<'db>(context: &mut ScopedRuleContext<'db, '_, '_>, node: P<'db, Node<'db>>) {
    let binary = node.as_binary_expression();
    let left = ast::skip_parentheses(binary.left);
    let right = ast::skip_parentheses(binary.right());
    if is_empty_string_literal(right) {
        let t = context.checker.get_type_at_location(left);
        if does_underlying_type_match_flag(t, TypeFlags::StringLike) {
            report_with_suggestions(
                context,
                node,
                left,
                t,
                Range {
                    pos: left.end().expect_source("parsed lint node"),
                    end: node.end().expect_source("parsed lint node"),
                },
                "string",
            );
        }
        return;
    }
    if is_empty_string_literal(left) {
        let t = context.checker.get_type_at_location(right);
        if does_underlying_type_match_flag(t, TypeFlags::StringLike) {
            report_with_suggestions(
                context,
                node,
                right,
                t,
                Range {
                    pos: trim_node_range(context.source_file, node).pos,
                    end: trim_node_range(context.source_file, right).pos,
                },
                "string",
            );
        }
    }
}

fn report_plus_equals<'db>(context: &mut ScopedRuleContext<'db, '_, '_>, node: P<'db, Node<'db>>) {
    let binary = node.as_binary_expression();
    if !is_empty_string_literal(binary.right()) || binary.left.kind() != Kind::Identifier {
        return;
    }
    let t = context.checker.get_type_at_location(binary.left);
    if !does_underlying_type_match_flag(t, TypeFlags::StringLike) {
        return;
    }
    let suggestions = if context.options.fix_suggestions {
        let mut remove_fix = build_wrapping_fix(context, node, &[binary.left], None);
        if let Some(parent) =
            node.parent().filter(|parent| parent.kind() == Kind::ExpressionStatement)
        {
            let replacement = if let Some(grandparent) =
                parent.parent().filter(|grandparent| grandparent.can_have_statements())
            {
                if removing_statement_causes_asi_hazard(context.source_file, grandparent, parent) {
                    ";"
                } else {
                    ""
                }
            } else {
                "{}"
            };
            remove_fix = replace_node(context.source_file, parent, replacement.into());
        }
        vec![
            Suggestion { message: MessageId::SuggestRemove.message(), fixes: vec![remove_fix] },
            Suggestion {
                message: MessageId::SuggestSatisfies.message(),
                fixes: vec![build_wrapping_fix(context, node, &[binary.left], Some("string"))],
            },
        ]
    } else {
        Vec::new()
    };
    report_conversion(
        context,
        trim_node_range(context.source_file, node),
        trim_node_range(context.source_file, binary.left),
        t,
        suggestions,
    );
}

fn report_builtin_conversion_call<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
) {
    let call = node.as_call_expression();
    let callee = ast::skip_parentheses(call.expression);
    let arguments = call.arguments().nodes();
    if callee.kind() != Kind::Identifier || arguments.len() != 1 {
        return;
    }
    let argument = arguments[0];
    if argument.kind() == Kind::SpreadElement {
        return;
    }
    let (flag, builtins, primitive): (_, &[&str], _) = match callee.text() {
        "BigInt" => (TypeFlags::BigIntLike, &["BigInt", "BigIntConstructor"], "bigint"),
        "Boolean" => (TypeFlags::BooleanLike, &["Boolean", "BooleanConstructor"], "boolean"),
        "Number" => (TypeFlags::NumberLike, &["Number", "NumberConstructor"], "number"),
        "String" => (TypeFlags::StringLike, &["String", "StringConstructor"], "string"),
        _ => return,
    };
    if let Some(symbol) = context.checker.get_symbol_at_location_exported(callee)
        && symbol.declarations().iter().any(|&declaration| {
            ast::get_source_file_of_node(declaration) == Some(context.source_file)
        })
    {
        return;
    }
    let callee_type = context.checker.get_type_at_location(callee);
    if !utils::is_builtin_symbol_like(context.program, context.checker, callee_type, builtins) {
        return;
    }
    let t = utils::get_constrained_type_at_location(context.checker, argument);
    if !does_underlying_type_match_flag(t, flag) {
        return;
    }
    report_with_suggestions(
        context,
        node,
        argument,
        t,
        trim_node_range(context.source_file, callee),
        primitive,
    );
}

fn report_string_to_string_call<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
) {
    let call = node.as_call_expression();
    if call.expression.kind() != Kind::PropertyAccessExpression
        || !call.arguments().nodes().is_empty()
    {
        return;
    }
    let member = call.expression.as_property_access_expression();
    let name = call.expression.name().expect("property access name");
    if name.text() != "toString" {
        return;
    }
    let t = utils::get_constrained_type_at_location(context.checker, member.expression);
    if t.flags().intersects(TypeFlags::EnumLike)
        || t.symbol().is_some_and(|symbol| symbol.flags().intersects(SymbolFlags::EnumMember))
    {
        return;
    }
    if !does_underlying_type_match_flag(t, TypeFlags::StringLike) {
        return;
    }
    report_with_suggestions(
        context,
        node,
        member.expression,
        t,
        Range {
            pos: trim_node_range(context.source_file, name).pos,
            end: node.end().expect_source("parsed lint node"),
        },
        "string",
    );
}

fn report_unary_plus<'db>(context: &mut ScopedRuleContext<'db, '_, '_>, node: P<'db, Node<'db>>) {
    let unary = node.as_prefix_unary_expression();
    if unary.operator != Kind::PlusToken {
        return;
    }
    let t = context.checker.get_type_at_location(unary.operand);
    if !does_underlying_type_match_flag(t, TypeFlags::NumberLike) {
        return;
    }
    report_with_suggestions(
        context,
        node,
        unary.operand,
        t,
        Range {
            pos: trim_node_range(context.source_file, node).pos,
            end: trim_node_range(context.source_file, unary.operand).pos,
        },
        "number",
    );
}

fn report_double_unary<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    operator: Kind,
    primitive: &str,
) {
    let unary = node.as_prefix_unary_expression();
    if unary.operator != operator {
        return;
    }
    let Some(outer) = ast::walk_up_parenthesized_expressions(node.parent())
        .filter(|parent| parent.kind() == Kind::PrefixUnaryExpression)
    else {
        return;
    };
    let parent = outer.as_prefix_unary_expression();
    if parent.operator != operator || ast::skip_parentheses(parent.operand) != node {
        return;
    }
    let t = context.checker.get_type_at_location(unary.operand);
    if if operator == Kind::ExclamationToken {
        !does_underlying_type_match_flag(t, TypeFlags::BooleanLike)
    } else {
        !is_all_number_literal_integers(t)
    } {
        return;
    }
    report_with_suggestions(
        context,
        outer,
        unary.operand,
        t,
        Range {
            pos: trim_node_range(context.source_file, outer).pos,
            end: trim_node_range(context.source_file, node).pos + 1,
        },
        primitive,
    );
}

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for NoUnnecessaryTypeConversion {
    fn listens_to(&self, listener: Listener) -> bool {
        matches!(
            listener,
            Listener::Enter(
                Kind::BinaryExpression | Kind::CallExpression | Kind::PrefixUnaryExpression
            )
        )
    }

    fn visit(
        &mut self,
        _: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        match node.kind() {
            Kind::BinaryExpression => match node.as_binary_expression().operator_token.kind() {
                Kind::PlusToken => report_binary_plus(context, node),
                Kind::PlusEqualsToken => report_plus_equals(context, node),
                _ => {}
            },
            Kind::CallExpression => {
                report_builtin_conversion_call(context, node);
                report_string_to_string_call(context, node);
            }
            Kind::PrefixUnaryExpression => {
                report_unary_plus(context, node);
                report_double_unary(context, node, Kind::ExclamationToken, "boolean");
                report_double_unary(context, node, Kind::TildeToken, "number");
            }
            _ => unreachable!("no-unnecessary-type-conversion listener"),
        }
    }
}
