//! Port of tsgolint's `internal/rules/no_array_delete/no_array_delete.go`.

use tsrs_ast::{self as ast, Kind, Node, SourceFile};
use tsrs_checker::{Checker, LiteralValue, SignatureKind, Type, TypeFlags};
use tsrs_core::P;

use crate::protocol::{Diagnostic, Fix, LabeledRange, Range, RuleMessage, Suggestion};
use crate::rule::{Listener, Rule, ScopedRuleContext, trim_node_range};
use crate::utils;

pub struct NoArrayDelete;

fn is_underlying_type_array<'db, 'cx>(
    checker: &mut Checker<'db, 'cx>,
    ty: P<'cx, Type<'db, 'cx>>,
) -> bool {
    if ty.flags().intersects(TypeFlags::Union) {
        ty.types().iter().all(|&member| is_underlying_type_array(checker, member))
    } else if ty.flags().intersects(TypeFlags::Intersection) {
        ty.types().iter().any(|&member| is_underlying_type_array(checker, member))
    } else {
        checker.is_array_or_tuple_type(ty)
    }
}

/// Reports whether `s` is a canonical ECMAScript array index
/// (an integer in `[0, 2^32 - 2]` with no leading zeros or sign).
fn is_array_index_string(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return false;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return false;
    }
    let mut n = 0u64;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return false;
        }
        n = n * 10 + u64::from(byte - b'0');
    }
    n < u64::from(u32::MAX)
}

fn is_all_digits(s: &str) -> bool {
    s.bytes().all(|byte| byte.is_ascii_digit())
}

fn can_be_array_index_key<'cx>(ty: P<'cx, Type<'_, 'cx>>) -> bool {
    let flags = ty.flags();

    if flags.intersects(TypeFlags::Union) {
        return ty.types().iter().any(|&member| can_be_array_index_key(member));
    }

    if flags.intersects(TypeFlags::Intersection) {
        return ty.types().iter().all(|&member| can_be_array_index_key(member));
    }

    if flags.intersects(TypeFlags::StringLiteral) {
        return matches!(
            ty.as_literal_type().value(),
            Some(LiteralValue::String(value)) if is_array_index_string(value)
        );
    }

    if flags.intersects(TypeFlags::BigIntLiteral) {
        return matches!(
            ty.as_literal_type().value(),
            Some(LiteralValue::BigInt(value)) if is_array_index_string(&value.string())
        );
    }

    if flags.intersects(TypeFlags::TemplateLiteral) {
        let texts = ty.as_template_literal_type().texts();
        let mut min_len = 0usize;
        for &text in texts {
            if !is_all_digits(text) {
                return false;
            }
            min_len += text.len();
        }
        for &member in ty.types() {
            if member.flags().intersects(TypeFlags::NumberLike | TypeFlags::BigIntLike) {
                min_len += 1;
            }
        }
        if min_len > 10 {
            return false;
        }
        if texts[0].starts_with('0') && min_len > 1 {
            return false;
        }
        if texts[0].len() == 10 && !is_array_index_string(texts[0]) {
            return false;
        }
        return true;
    }

    !flags.intersects(
        TypeFlags::ESSymbolLike
            | TypeFlags::BooleanLike
            | TypeFlags::Nullable
            | TypeFlags::Void
            | TypeFlags::Never,
    )
}

fn has_callable_splice<'db, 'cx>(
    checker: &mut Checker<'db, 'cx>,
    ty: P<'cx, Type<'db, 'cx>>,
    location: P<'db, Node<'db>>,
) -> bool {
    let Some(splice_prop) = checker.get_property_of_type(ty, "splice") else {
        return false;
    };
    let Some(splice_type) = checker.get_type_of_symbol_at_location(splice_prop, Some(location))
    else {
        return false;
    };
    !checker.get_signatures_of_type(splice_type, SignatureKind::Call).is_empty()
}

/// Removing `delete` at the start of an expression statement can expose a token
/// such as `(` or `[` that continues the previous statement across a newline.
/// Only insert a separator between sibling statements; inserting one inside an
/// unbraced if/loop body would turn that body into an empty statement.
fn needs_preceding_semicolon<'db>(
    context: &ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
) -> bool {
    let start = trim_node_range(context.source_file, node).pos;
    let mut current = Some(node);
    while let Some(statement) = current {
        if trim_node_range(context.source_file, statement).pos != start {
            break;
        }
        if statement.kind() == Kind::ExpressionStatement {
            let Some(parent) = statement.parent().filter(|parent| parent.can_have_statements())
            else {
                return false;
            };
            let statements = parent.statements();
            let Ok(index) = statements.binary_search_by_key(
                &statement.pos().expect_source("parsed statement"),
                |statement| statement.pos().expect_source("parsed statement"),
            ) else {
                return false;
            };
            if index == 0 {
                return false;
            }
            let previous = statements[index - 1];
            let end = previous.end().expect_source("parsed statement");
            return end > previous.pos().expect_source("parsed statement")
                && context.source_file.text().as_bytes()[end as usize - 1] != b';';
        }
        current = statement.parent();
    }
    false
}

fn is_start_of_export_default_needing_parentheses<'db>(
    source_file: P<'db, SourceFile<'db>>,
    mut current: P<'db, Node<'db>>,
    statement_start_token: Kind,
) -> bool {
    if !matches!(statement_start_token, Kind::ClassKeyword | Kind::FunctionKeyword) {
        return false;
    }
    let start = trim_node_range(source_file, current).pos;
    while let Some(parent) = current.parent() {
        if parent.kind() == Kind::ExportAssignment {
            let export = parent.as_export_assignment();
            if !export.is_export_equals() && export.expression() == current {
                return true;
            }
        }
        if trim_node_range(source_file, parent).pos != start {
            return false;
        }
        current = parent;
    }
    false
}

/// Removing `delete` before a line break in `return`/`throw`/`yield` exposes
/// `[no LineTerminator here]` ASI or a syntax error unless parenthesized on the
/// keyword's line.
fn needs_line_break_parentheses<'db>(
    source_file: P<'db, SourceFile<'db>>,
    mut current: P<'db, Node<'db>>,
    delete_token_end: u32,
    arg: P<'db, Node<'db>>,
) -> bool {
    let arg_start = trim_node_range(source_file, arg).pos;
    if !source_file.text()[delete_token_end as usize..arg_start as usize]
        .contains(['\r', '\n', '\u{2028}', '\u{2029}'])
    {
        return false;
    }
    let start = trim_node_range(source_file, current).pos;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            Kind::ReturnStatement => {
                return parent.as_return_statement().expression() == Some(current);
            }
            Kind::ThrowStatement => {
                return parent.as_throw_statement().expression() == current;
            }
            Kind::YieldExpression => {
                return parent.as_yield_expression().expression() == Some(current);
            }
            _ => {}
        }
        if trim_node_range(source_file, parent).pos != start {
            return false;
        }
        current = parent;
    }
    false
}

fn token_range(context: &ScopedRuleContext<'_, '_, '_>, pos: u32) -> Range {
    let range = tsrs_scanner::get_range_of_token_at_position(context.source_file, pos);
    Range { pos: range.source_pos().unwrap(), end: range.source_end().unwrap() }
}

fn use_splice_fixes<'db>(
    context: &ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    element: &ast::ElementAccessExpression<'db>,
    delete_range: Range,
    array_range: Range,
) -> Vec<Fix> {
    let argument_range = trim_node_range(context.source_file, element.argument_expression);

    let (left_bracket_range, mut left_bracket_replacement) =
        if let Some(question_dot) = element.question_dot_token() {
            (
                token_range(context, question_dot.end().expect_source("parsed question dot")),
                String::from("splice("),
            )
        } else {
            (token_range(context, array_range.end), String::from(".splice("))
        };

    let right_bracket_range = token_range(context, argument_range.end);
    let mut right_bracket_replacement = String::from(", 1)");

    if element.argument_expression.kind() == Kind::BinaryExpression
        && element.argument_expression.as_binary_expression().operator_token.kind()
            == Kind::CommaToken
    {
        left_bracket_replacement.push('(');
        right_bracket_replacement.insert(0, ')');
    }

    let arg = node.as_delete_expression().expression();
    let storage = tsrs_scanner::TokenStorage::default();
    let mut scanner = storage.scanner_for_source_file(
        &context.source_file,
        arg.pos().expect_source("parsed delete operand"),
    );
    let mut first_token = scanner.token();
    let statement_start_token = if first_token == Kind::AsyncKeyword
        && scanner.scan() == Kind::FunctionKeyword
        && !scanner.has_preceding_line_break()
    {
        Kind::FunctionKeyword
    } else {
        first_token
    };

    let wrap_in_parens = utils::is_start_of_arrow_function_body_needing_parentheses(
        context.source_file,
        node,
        first_token,
    ) || utils::is_start_of_expression_statement_needing_parentheses(
        context.source_file,
        node,
        statement_start_token,
    ) || is_start_of_export_default_needing_parentheses(
        context.source_file,
        node,
        statement_start_token,
    );
    if wrap_in_parens {
        first_token = Kind::OpenParenToken;
    }

    let mut delete_replacement = "";
    if matches!(
        first_token,
        Kind::OpenParenToken
            | Kind::OpenBracketToken
            | Kind::SlashToken
            | Kind::SlashEqualsToken
            | Kind::NoSubstitutionTemplateLiteral
            | Kind::TemplateHead
    ) && needs_preceding_semicolon(context, node)
    {
        delete_replacement = ";";
    }
    let line_break_parens = !wrap_in_parens
        && needs_line_break_parentheses(context.source_file, node, delete_range.end, arg);
    if line_break_parens {
        delete_replacement = "(";
    }

    if wrap_in_parens {
        right_bracket_replacement.push(')');
    }

    let mut fixes = Vec::with_capacity(4);
    fixes.push(Fix { range: delete_range, text: delete_replacement.into() });
    if wrap_in_parens {
        let arg_start = trim_node_range(context.source_file, arg).pos;
        fixes.push(Fix { range: Range { pos: arg_start, end: arg_start }, text: "(".into() });
    }
    fixes.push(Fix { range: left_bracket_range, text: left_bracket_replacement });
    fixes.push(Fix { range: right_bracket_range, text: right_bracket_replacement });
    if line_break_parens {
        let arg_end = arg.end().expect_source("parsed delete operand");
        fixes.push(Fix { range: Range { pos: arg_end, end: arg_end }, text: ")".into() });
    }
    fixes
}

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for NoArrayDelete {
    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::DeleteExpression)
    }

    fn visit(
        &mut self,
        _: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        let deleted = ast::skip_parentheses(node.as_delete_expression().expression());
        if deleted.kind() != Kind::ElementAccessExpression {
            return;
        }
        let element = deleted.as_element_access_expression();
        let arg_type = utils::get_constrained_type_at_location(context.checker, element.expression);
        if !is_underlying_type_array(context.checker, arg_type) {
            return;
        }
        let key_type =
            utils::get_constrained_type_at_location(context.checker, element.argument_expression);
        if !can_be_array_index_key(key_type) {
            return;
        }

        let delete_range = token_range(context, node.pos().expect_source("parsed lint node"));
        let array_range = trim_node_range(context.source_file, element.expression);
        let suggestions = if context.options.fix_suggestions
            && context.checker.is_type_assignable_to(key_type, context.checker.number_type)
            && has_callable_splice(context.checker, arg_type, element.expression)
        {
            vec![Suggestion {
                message: RuleMessage {
                    id: "useSplice".into(),
                    description: "Use `array.splice()` instead.".into(),
                    ..Default::default()
                },
                fixes: use_splice_fixes(context, node, element, delete_range, array_range),
            }]
        } else {
            Vec::new()
        };
        context.report_diagnostic(Diagnostic {
            range: Some(delete_range),
            message: RuleMessage {
                id: "noArrayDelete".into(),
                description: "Using the `delete` operator with an array expression is unsafe."
                    .into(),
                ..Default::default()
            },
            labeled_ranges: vec![LabeledRange {
                label: "This expression evaluates to an array.".into(),
                range: array_range,
            }],
            suggestions,
            ..Default::default()
        });
    }
}
