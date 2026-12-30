//! Port of tsgolint's `internal/rules/no_unnecessary_boolean_literal_compare/no_unnecessary_boolean_literal_compare.go`.

use tsrs_ast::{self as ast, Kind, Node, NodeFlags, SourceFile};
use tsrs_checker::{Checker, Type, TypeFlags};
use tsrs_core::{P, json::Value};

use crate::protocol::{Fix, Range, RuleMessage};
use crate::rule::{Listener, Rule, ScopedRuleContext, replace_node, trim_node_range};
use crate::utils;

pub struct NoUnnecessaryBooleanLiteralCompare {
    allow_nullable_false: bool,
    allow_nullable_true: bool,
}

struct BooleanComparison<'db> {
    expression: P<'db, Node<'db>>,
    literal_boolean: bool,
    negated: bool,
    nullable: bool,
}

#[derive(Clone, Copy)]
enum MessageId {
    ComparingNullableToFalse,
    ComparingNullableToTrueDirect,
    ComparingNullableToTrueNegated,
    Direct,
    Negated,
    NoStrictNullCheck,
}

impl MessageId {
    fn message(self) -> RuleMessage {
        let (id, description) = match self {
            Self::ComparingNullableToFalse => (
                "comparingNullableToFalse",
                "This expression unnecessarily compares a nullable boolean value to false instead of using the ?? operator to provide a default.",
            ),
            Self::ComparingNullableToTrueDirect => (
                "comparingNullableToTrueDirect",
                "This expression unnecessarily compares a nullable boolean value to true instead of using it directly.",
            ),
            Self::ComparingNullableToTrueNegated => (
                "comparingNullableToTrueNegated",
                "This expression unnecessarily compares a nullable boolean value to true instead of negating it.",
            ),
            Self::Direct => (
                "direct",
                "This expression unnecessarily compares a boolean value to a boolean instead of using it directly.",
            ),
            Self::Negated => (
                "negated",
                "This expression unnecessarily compares a boolean value to a boolean instead of negating it.",
            ),
            Self::NoStrictNullCheck => (
                "noStrictNullCheck",
                "This rule requires the `strictNullChecks` compiler option to be turned on to function correctly.",
            ),
        };
        RuleMessage { id: id.into(), description: description.into(), ..Default::default() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BooleanTypeKind {
    None,
    Boolean,
    NullableBoolean,
}

/// Reports whether `t` (expanding unions and resolving constrained type
/// parameters) contains only boolean types, only boolean and nullish types, or
/// other types.
fn classify_boolean_type<'db, 'cx>(
    checker: &mut Checker<'db, 'cx>,
    t: P<'cx, Type<'db, 'cx>>,
) -> BooleanTypeKind {
    let mut has_boolean = false;
    let mut has_nullish = false;

    for &part in utils::union_type_parts(&t) {
        let constraint = if part.flags().intersects(TypeFlags::TypeParameter) {
            let Some(constraint) = checker.get_base_constraint_of_type(part) else {
                return BooleanTypeKind::None;
            };
            constraint
        } else {
            part
        };
        for &resolved in utils::union_type_parts(&constraint) {
            if resolved.flags().intersects(TypeFlags::BooleanLike) {
                has_boolean = true;
            } else if resolved.flags().intersects(TypeFlags::Undefined | TypeFlags::Null) {
                has_nullish = true;
            } else if resolved.flags().intersects(TypeFlags::Never) {
                // `never` contributes nothing to the union classification.
            } else {
                return BooleanTypeKind::None;
            }
        }
    }

    if !has_boolean {
        BooleanTypeKind::None
    } else if has_nullish {
        BooleanTypeKind::NullableBoolean
    } else {
        BooleanTypeKind::Boolean
    }
}

fn is_at_start_of_expression_statement<'db>(
    source_file: P<'db, SourceFile<'db>>,
    node: P<'db, Node<'db>>,
) -> bool {
    let start = trim_node_range(source_file, node).pos;
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        if trim_node_range(source_file, parent).pos != start {
            break;
        }
        if parent.kind() == Kind::ExpressionStatement {
            return true;
        }
        ancestor = parent.parent();
    }
    false
}

fn needs_parentheses_at_start_of_expression<'db>(
    source_file: P<'db, SourceFile<'db>>,
    mutated_node: P<'db, Node<'db>>,
    expr: P<'db, Node<'db>>,
) -> bool {
    let storage = tsrs_scanner::TokenStorage::default();
    let mut scanner =
        storage.scanner_for_source_file(&source_file, expr.pos().expect_source("parsed lint node"));
    let first_token = scanner.token();
    if utils::is_start_of_arrow_function_body_needing_parentheses(
        source_file,
        mutated_node,
        first_token,
    ) {
        return true;
    }
    match first_token {
        Kind::OpenBraceToken | Kind::ClassKeyword | Kind::FunctionKeyword | Kind::AtToken => {
            is_at_start_of_expression_statement(source_file, mutated_node)
        }
        Kind::AsyncKeyword => {
            scanner.scan() == Kind::FunctionKeyword
                && !scanner.has_preceding_line_break()
                && is_at_start_of_expression_statement(source_file, mutated_node)
        }
        Kind::LetKeyword => {
            scanner.scan() == Kind::OpenBracketToken
                && is_at_start_of_expression_statement(source_file, mutated_node)
        }
        _ => false,
    }
}

fn contains_unparenthesized_in_operator<'db>(node: P<'db, Node<'db>>) -> bool {
    match node.kind() {
        Kind::BinaryExpression => {
            let binary = node.as_binary_expression();
            binary.operator_token.kind() == Kind::InKeyword
                || contains_unparenthesized_in_operator(binary.left)
                || contains_unparenthesized_in_operator(binary.right())
        }
        Kind::AsExpression | Kind::SatisfiesExpression => {
            contains_unparenthesized_in_operator(node.expression().expect("assertion expression"))
        }
        _ => false,
    }
}

fn needs_parentheses_for_parent<'db>(
    source_file: P<'db, SourceFile<'db>>,
    mutated_node: P<'db, Node<'db>>,
    expr: P<'db, Node<'db>>,
) -> bool {
    if mutated_node.flags().intersects(NodeFlags::DisallowInContext)
        && contains_unparenthesized_in_operator(expr)
    {
        return true;
    }

    if needs_parentheses_at_start_of_expression(source_file, mutated_node, expr) {
        return true;
    }

    let Some(parent) = mutated_node.parent() else {
        return false;
    };
    let expr_prec = ast::get_expression_precedence(expr);
    match parent.kind() {
        Kind::BinaryExpression | Kind::AsExpression | Kind::SatisfiesExpression => {
            expr_prec <= ast::get_expression_precedence(parent)
        }
        Kind::PrefixUnaryExpression
        | Kind::TypeOfExpression
        | Kind::VoidExpression
        | Kind::DeleteExpression
        | Kind::AwaitExpression
        | Kind::TypeAssertionExpression => expr_prec < ast::get_expression_precedence(parent),
        _ => false,
    }
}

fn starts_with_asi_hazard(text: &str) -> bool {
    matches!(text.as_bytes().first(), Some(b'(' | b'[' | b'+' | b'-' | b'/' | b'`' | b'<'))
}

// A leading token like `(`, `[`, `+`, `-`, `/`, template backtick, or `<` can
// continue the previous statement across a newline. Only insert a separator
// between sibling statements; inserting one inside an unbraced if/loop body
// would turn that body into an empty statement.
fn needs_preceding_semicolon<'db>(
    source_file: P<'db, SourceFile<'db>>,
    node: P<'db, Node<'db>>,
) -> bool {
    let start = trim_node_range(source_file, node).pos;
    let mut current = Some(node);
    while let Some(statement) = current {
        if trim_node_range(source_file, statement).pos != start {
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
                && source_file.text().as_bytes()[end as usize - 1] != b';';
        }
        current = statement.parent();
    }
    false
}

fn ensure_leading_token_separation<'db>(
    source_file: P<'db, SourceFile<'db>>,
    mutated_node: P<'db, Node<'db>>,
    replacement: String,
) -> String {
    let source_text = source_file.text();
    let mutated_start = trim_node_range(source_file, mutated_node).pos as usize;
    if let Some(prev_char) = source_text[..mutated_start].chars().next_back()
        && let Some(first_char) = replacement.chars().next()
        && ((tsrs_scanner::is_identifier_part(u32::from(prev_char))
            && (tsrs_scanner::is_identifier_part(u32::from(first_char)) || first_char == '\\'))
            || (prev_char == '/' && first_char == '/')
            || (prev_char == '<' && replacement.starts_with("!--")))
    {
        return format!(" {replacement}");
    }
    replacement
}

fn ensure_trailing_token_separation<'db>(
    source_file: P<'db, SourceFile<'db>>,
    mutated_node: P<'db, Node<'db>>,
    replacement: String,
) -> String {
    let source_text = source_file.text();
    let mutated_end = mutated_node.end().expect_source("parsed lint node") as usize;
    if let Some(last_char) = replacement.chars().next_back()
        && let Some(next_char) = source_text.get(mutated_end..).and_then(|tail| tail.chars().next())
        && tsrs_scanner::is_identifier_part(u32::from(last_char))
        && tsrs_scanner::is_identifier_part(u32::from(next_char))
    {
        return format!("{replacement} ");
    }
    replacement
}

fn get_boolean_comparison<'db, 'cx>(
    context: &mut ScopedRuleContext<'db, 'cx, '_>,
    node: P<'db, Node<'db>>,
) -> Option<BooleanComparison<'db>> {
    let binary = node.as_binary_expression();
    let negated = match binary.operator_token.kind() {
        Kind::ExclamationEqualsToken | Kind::ExclamationEqualsEqualsToken => true,
        Kind::EqualsEqualsToken | Kind::EqualsEqualsEqualsToken => false,
        _ => return None,
    };
    let deconstruct =
        |against: P<'db, Node<'db>>, expression| match ast::skip_parentheses(against).kind() {
            Kind::TrueKeyword => Some((expression, true)),
            Kind::FalseKeyword => Some((expression, false)),
            _ => None,
        };
    let (expression, literal_boolean) = deconstruct(binary.right(), binary.left)
        .or_else(|| deconstruct(binary.left, binary.right()))?;
    let t = context.checker.get_type_at_location(expression);
    let nullable = match classify_boolean_type(context.checker, t) {
        BooleanTypeKind::Boolean => false,
        BooleanTypeKind::NullableBoolean => true,
        BooleanTypeKind::None => return None,
    };
    Some(BooleanComparison { expression, literal_boolean, negated, nullable })
}

fn is_conditional_test<'db>(mut node: P<'db, Node<'db>>) -> bool {
    while let Some(parent) = node.parent() {
        match parent.kind() {
            Kind::ParenthesizedExpression => {}
            Kind::BinaryExpression => {
                if !matches!(
                    parent.as_binary_expression().operator_token.kind(),
                    Kind::AmpersandAmpersandToken | Kind::BarBarToken
                ) {
                    return false;
                }
            }
            Kind::IfStatement => return parent.as_if_statement().expression == node,
            Kind::WhileStatement => return parent.as_while_statement().expression == node,
            Kind::DoStatement => return parent.as_do_statement().expression == node,
            Kind::ForStatement => return parent.as_for_statement().condition == Some(node),
            Kind::ConditionalExpression => {
                return parent.as_conditional_expression().condition == node;
            }
            Kind::PrefixUnaryExpression => {
                return parent.as_prefix_unary_expression().operator == Kind::ExclamationToken;
            }
            _ => return false,
        }
        node = parent;
    }
    false
}

fn comparison_fixes<'db>(
    context: &ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    comparison: &BooleanComparison<'db>,
) -> Vec<Fix> {
    let mut parent = node.parent();
    while parent.is_some_and(|parent| parent.kind() == Kind::ParenthesizedExpression) {
        parent = parent.unwrap().parent();
    }
    let is_unary_negation = parent.is_some_and(|parent| {
        parent.kind() == Kind::PrefixUnaryExpression
            && parent.as_prefix_unary_expression().operator == Kind::ExclamationToken
    });
    let should_negate = comparison.negated != comparison.literal_boolean;
    let mutated_node = if is_unary_negation { parent.unwrap() } else { node };

    let expr_range = trim_node_range(context.source_file, comparison.expression);
    let expr_text = &context.source_file.text()[expr_range.pos as usize..expr_range.end as usize];
    let is_standalone_expression_statement =
        mutated_node.parent().is_some_and(|parent| parent.kind() == Kind::ExpressionStatement);
    let negate_result = should_negate == is_unary_negation;

    if comparison.nullable
        && comparison.literal_boolean
        && !negate_result
        && !is_conditional_test(mutated_node)
    {
        let text = if utils::is_strong_precedence_node(comparison.expression) {
            expr_text.to_owned()
        } else {
            format!("({expr_text})")
        };
        // Coercion preserves both the boolean result and TypeScript's narrowing.
        let mut replacement = if is_standalone_expression_statement {
            format!("!!{text}")
        } else {
            format!("(!!{text})")
        };
        if !is_standalone_expression_statement
            && needs_preceding_semicolon(context.source_file, mutated_node)
        {
            replacement.insert(0, ';');
        }
        return vec![replace_node(context.source_file, mutated_node, replacement)];
    }

    if comparison.nullable && !comparison.literal_boolean {
        if negate_result {
            return vec![replace_node(
                context.source_file,
                mutated_node,
                format!("!({expr_text} ?? true)"),
            )];
        }
        let mut replacement = if is_standalone_expression_statement
            && !needs_parentheses_at_start_of_expression(
                context.source_file,
                mutated_node,
                comparison.expression,
            ) {
            format!("{expr_text} ?? true")
        } else {
            format!("({expr_text} ?? true)")
        };
        if starts_with_asi_hazard(&replacement)
            && needs_preceding_semicolon(context.source_file, mutated_node)
        {
            replacement.insert(0, ';');
        }
        replacement =
            ensure_leading_token_separation(context.source_file, mutated_node, replacement);
        return vec![replace_node(context.source_file, mutated_node, replacement)];
    }

    if negate_result {
        if !utils::is_strong_precedence_node(comparison.expression) {
            return vec![replace_node(
                context.source_file,
                mutated_node,
                format!("!({expr_text})"),
            )];
        }
        let pos = trim_node_range(context.source_file, mutated_node).pos;
        return vec![
            replace_node(
                context.source_file,
                mutated_node,
                ensure_trailing_token_separation(
                    context.source_file,
                    mutated_node,
                    expr_text.to_owned(),
                ),
            ),
            Fix { range: Range { pos, end: pos }, text: "!".into() },
        ];
    }

    let mut replacement =
        if needs_parentheses_for_parent(context.source_file, mutated_node, comparison.expression) {
            format!("({expr_text})")
        } else {
            expr_text.to_owned()
        };
    if starts_with_asi_hazard(&replacement)
        && needs_preceding_semicolon(context.source_file, mutated_node)
    {
        replacement.insert(0, ';');
    }
    replacement = ensure_leading_token_separation(context.source_file, mutated_node, replacement);
    replacement = ensure_trailing_token_separation(context.source_file, mutated_node, replacement);
    vec![replace_node(context.source_file, mutated_node, replacement)]
}

impl NoUnnecessaryBooleanLiteralCompare {
    pub fn new(options: &Value) -> Result<Self, String> {
        let object = match options {
            Value::Null => None,
            Value::Object(object) => Some(object),
            _ => {
                return Err(
                    "no-unnecessary-boolean-literal-compare: options must be an object".into()
                );
            }
        };
        let boolean = |name: &str| match object.and_then(|object| object.get(name)) {
            None | Some(Value::Null) => Ok(true),
            Some(Value::Bool(value)) => Ok(*value),
            _ => Err(format!("no-unnecessary-boolean-literal-compare: {name} must be a boolean")),
        };
        Ok(Self {
            allow_nullable_false: boolean("allowComparingNullableBooleansToFalse")?,
            allow_nullable_true: boolean("allowComparingNullableBooleansToTrue")?,
        })
    }
}

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for NoUnnecessaryBooleanLiteralCompare {
    fn initialize(&mut self, context: &mut ScopedRuleContext<'db, 'cx, '_>) {
        let options = context.program.options();
        if !options.get_strict_option_value(options.strict_null_checks) {
            context.report_range(Range { pos: 0, end: 0 }, MessageId::NoStrictNullCheck.message());
        }
    }

    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::BinaryExpression)
    }

    fn visit(
        &mut self,
        _: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        let Some(comparison) = get_boolean_comparison(context, node) else {
            return;
        };
        if comparison.nullable
            && (comparison.literal_boolean && self.allow_nullable_true
                || !comparison.literal_boolean && self.allow_nullable_false)
        {
            return;
        }
        let id = if comparison.nullable {
            if comparison.literal_boolean {
                if comparison.negated {
                    MessageId::ComparingNullableToTrueNegated
                } else {
                    MessageId::ComparingNullableToTrueDirect
                }
            } else {
                MessageId::ComparingNullableToFalse
            }
        } else if comparison.negated {
            MessageId::Negated
        } else {
            MessageId::Direct
        };
        let fixes = if context.options.fix {
            comparison_fixes(context, node, &comparison)
        } else {
            Vec::new()
        };
        context.report_node_with_fixes(node, id.message(), || fixes);
    }
}
