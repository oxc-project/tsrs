use rustc_hash::FxHashSet;
use tsrs_ast::{self as ast, Kind, Node, Symbol, TokenFlags};
use tsrs_checker::{Checker, Type};
use tsrs_core::P;

use crate::protocol::{Fix, RuleMessage};
use crate::rule::{Listener, Rule, ScopedRuleContext, replace_node, trim_node_range};
use crate::utils::{
    get_constant_variable_initializer, get_type_name, is_strong_precedence_node, union_type_parts,
};

pub struct PreferRegexpExec;

fn build_reg_exp_exec_over_string_match_message() -> RuleMessage {
    RuleMessage {
        id: "regExpExecOverStringMatch".into(),
        description: "Use the `RegExp#exec()` method instead.".into(),
        ..Default::default()
    }
}

const ARGUMENT_TYPE_STRING: u8 = 2;
const ARGUMENT_TYPE_REG_EXP: u8 = 4;

#[derive(Default)]
enum StaticArgumentValue<'db> {
    #[default]
    Unknown,
    String,
    RegExp(&'db str),
    Other,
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
        | Kind::AwaitExpression => true,
        Kind::PropertyAccessExpression
        | Kind::ElementAccessExpression
        | Kind::CallExpression
        | Kind::NewExpression => parent.expression() == Some(node),
        Kind::TaggedTemplateExpression => parent.as_tagged_template_expression().tag == node,
        _ => false,
    }
}

fn build_wrapping_fix<'db>(
    context: &ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    inner_nodes: [P<'db, Node<'db>>; 2],
    wrap: impl FnOnce(&str, &str) -> String,
) -> Fix {
    let codes = inner_nodes.map(|inner| {
        let range = trim_node_range(context.source_file, inner);
        let text = &context.source_file.text()[range.pos as usize..range.end as usize];
        if is_strong_precedence_node(inner) { text.to_owned() } else { format!("({text})") }
    });
    let mut code = wrap(&codes[0], &codes[1]);
    if is_weak_precedence_parent(node) && !is_node_parenthesized(node) {
        code = format!("({code})");
    }
    replace_node(context.source_file, node, code)
}

fn extract_regex_literal_flags<'db>(node: P<'db, Node<'db>>) -> Option<&'db str> {
    if node.kind() != Kind::RegularExpressionLiteral {
        return None;
    }
    let text = node.as_regular_expression_literal().text();
    if text.len() < 2 || !text.starts_with('/') {
        return None;
    }
    let bytes = text.as_bytes();
    let closing_slash = (1..bytes.len()).rev().find(|&index| {
        bytes[index] == b'/'
            && bytes[..index].iter().rev().take_while(|&&byte| byte == b'\\').count() % 2 == 0
    })?;
    Some(&text[closing_slash + 1..])
}

fn is_string_literal<'db>(node: P<'db, Node<'db>>) -> bool {
    node.kind() == Kind::StringLiteral
}

fn is_reg_exp_constructor_call<'db>(node: P<'db, Node<'db>>) -> bool {
    matches!(node.kind(), Kind::CallExpression | Kind::NewExpression)
        && node
            .expression()
            .is_some_and(|callee| callee.kind() == Kind::Identifier && callee.text() == "RegExp")
}

fn is_undefined_literal<'db>(node: P<'db, Node<'db>>) -> bool {
    node.kind() == Kind::VoidExpression
        || node.kind() == Kind::Identifier && node.text() == "undefined"
}

fn definitely_does_not_contain_global_flag<'db>(node: P<'db, Node<'db>>) -> bool {
    let node = ast::skip_parentheses(node);
    if !is_reg_exp_constructor_call(node) {
        return false;
    }
    let Some(&flags) = node.arguments().get(1) else {
        return true;
    };
    let flags = ast::skip_parentheses(flags);
    if is_undefined_literal(flags) {
        return true;
    }
    is_string_literal(flags) && !flags.text().contains('g')
}

fn get_static_argument_value<'db>(
    checker: &mut Checker<'db, '_>,
    node: P<'db, Node<'db>>,
    visited: &mut FxHashSet<P<'db, Symbol<'db>>>,
) -> StaticArgumentValue<'db> {
    let node = ast::skip_parentheses(node);
    match node.kind() {
        Kind::StringLiteral => return StaticArgumentValue::String,
        Kind::RegularExpressionLiteral => {
            return extract_regex_literal_flags(node)
                .map_or(StaticArgumentValue::Unknown, StaticArgumentValue::RegExp);
        }
        Kind::NoSubstitutionTemplateLiteral
        | Kind::NumericLiteral
        | Kind::TrueKeyword
        | Kind::FalseKeyword
        | Kind::NullKeyword => return StaticArgumentValue::Other,
        Kind::Identifier => {
            let Some(symbol) = checker.get_symbol_at_location_exported(node) else {
                return StaticArgumentValue::Unknown;
            };
            if !visited.insert(symbol) {
                return StaticArgumentValue::Unknown;
            }
            let result = get_constant_variable_initializer(checker, node)
                .map(|initializer| get_static_argument_value(checker, initializer, visited));
            visited.remove(&symbol);
            return result.unwrap_or_default();
        }
        Kind::AsExpression | Kind::TypeAssertionExpression | Kind::NonNullExpression => {
            return get_static_argument_value(checker, node.expression().unwrap(), visited);
        }
        _ => {}
    }
    if is_reg_exp_constructor_call(node) {
        let arguments = node.arguments();
        let mut pattern = "";
        let mut flags = "";
        if let Some(&pattern_node) = arguments.first() {
            let pattern_node = ast::skip_parentheses(pattern_node);
            if is_string_literal(pattern_node) {
                pattern = pattern_node.text();
            } else if let StaticArgumentValue::RegExp(regexp_flags) =
                get_static_argument_value(checker, pattern_node, visited)
            {
                flags = regexp_flags;
            } else {
                return StaticArgumentValue::Unknown;
            }
        }
        if let Some(&flags_node) = arguments.get(1) {
            let flags_node = ast::skip_parentheses(flags_node);
            if is_string_literal(flags_node) {
                flags = flags_node.text();
            } else if !is_undefined_literal(flags_node) {
                return StaticArgumentValue::Unknown;
            }
        }
        if !is_valid_reg_exp_literal(&(reg_exp_literal_from_pattern(pattern) + flags)) {
            return StaticArgumentValue::Unknown;
        }
        return StaticArgumentValue::RegExp(flags);
    }
    StaticArgumentValue::Unknown
}

fn collect_argument_types<'db, 'cx>(
    checker: &mut Checker<'db, 'cx>,
    types: &[P<'cx, Type<'db, 'cx>>],
) -> u8 {
    let mut result = 0;
    for &ty in types {
        match get_type_name(checker, ty).as_ref() {
            "RegExp" => result |= ARGUMENT_TYPE_REG_EXP,
            "string" => result |= ARGUMENT_TYPE_STRING,
            _ => {}
        }
    }
    result
}

fn report_with_fix<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    report_node: P<'db, Node<'db>>,
    call_node: P<'db, Node<'db>>,
    object_node: P<'db, Node<'db>>,
    argument_node: P<'db, Node<'db>>,
    build_expression: impl FnOnce(&str, &str) -> String,
) {
    let fixes = if context.options.fix {
        vec![build_wrapping_fix(context, call_node, [object_node, argument_node], build_expression)]
    } else {
        Vec::new()
    };
    context.report_diagnostic(crate::protocol::Diagnostic {
        range: Some(trim_node_range(context.source_file, report_node)),
        message: build_reg_exp_exec_over_string_match_message(),
        fixes,
        ..Default::default()
    });
}

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for PreferRegexpExec {
    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::CallExpression)
    }

    fn visit(
        &mut self,
        _: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        if node.arguments().len() != 1 {
            return;
        }
        let callee = node.as_call_expression().expression;
        if !matches!(callee.kind(), Kind::PropertyAccessExpression | Kind::ElementAccessExpression)
        {
            return;
        }
        let (property_name, ok) = context.checker.get_accessed_property_name(callee);
        if !ok || property_name != "match" {
            return;
        }
        let object_node = callee.expression().unwrap();
        let object_type = context.checker.get_type_at_location(object_node);
        if get_type_name(context.checker, object_type) != "string" {
            return;
        }
        let argument_node = node.arguments()[0];
        let static_argument =
            get_static_argument_value(context.checker, argument_node, &mut FxHashSet::default());
        let argument_type = context.checker.get_type_at_location(argument_node);
        let argument_types =
            collect_argument_types(context.checker, union_type_parts(&argument_type));
        if matches!(static_argument, StaticArgumentValue::RegExp(flags) if flags.contains('g'))
            || matches!(static_argument, StaticArgumentValue::Unknown)
                && argument_types & ARGUMENT_TYPE_REG_EXP != 0
                && !definitely_does_not_contain_global_flag(argument_node)
        {
            return;
        }
        let report_node = if callee.kind() == Kind::PropertyAccessExpression {
            callee.as_property_access_expression().name()
        } else {
            callee.as_element_access_expression().argument_expression
        };
        if is_string_literal(argument_node) {
            let pattern = tsrs_core::stringutil::js_string_as_wtf8(argument_node.text());
            // The Go scanner sees invalid bytes as replacement characters, but a fix
            // containing those bytes cannot be sent through the JSON protocol.
            let pattern = String::from_utf8_lossy(&pattern);
            if context.options.fix && matches!(pattern, std::borrow::Cow::Owned(_)) {
                return;
            }
            let literal = reg_exp_literal_from_pattern(&pattern);
            if !is_valid_reg_exp_literal(&literal) {
                return;
            }
            report_with_fix(context, report_node, node, object_node, argument_node, |object, _| {
                format!("{literal}.exec({object})")
            });
            return;
        }
        match argument_types {
            ARGUMENT_TYPE_REG_EXP => {
                report_with_fix(
                    context,
                    report_node,
                    node,
                    object_node,
                    argument_node,
                    |object, arg| format!("{arg}.exec({object})"),
                );
            }
            ARGUMENT_TYPE_STRING => {
                report_with_fix(
                    context,
                    report_node,
                    node,
                    object_node,
                    argument_node,
                    |object, arg| format!("RegExp({arg}).exec({object})"),
                );
            }
            _ => {}
        }
    }
}

/// The literal that `RegExp(pattern).toString()` produces, escaping slashes outside character classes and line
/// terminators.
fn reg_exp_literal_from_pattern(pattern: &str) -> String {
    if pattern.is_empty() {
        return "/(?:)/".into();
    }
    let mut literal = String::with_capacity(pattern.len() + 2);
    literal.push('/');
    let mut in_character_class = false;
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&next) = chars.peek()
        {
            if !is_line_terminator(next) {
                literal.push(ch);
                literal.push(next);
                chars.next();
            }
            continue;
        }
        match ch {
            '/' if !in_character_class => literal.push_str("\\/"),
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\u{2028}' => literal.push_str("\\u2028"),
            '\u{2029}' => literal.push_str("\\u2029"),
            _ => {
                match ch {
                    '[' => in_character_class = true,
                    ']' => in_character_class = false,
                    _ => {}
                }
                literal.push(ch);
            }
        }
    }
    literal.push('/');
    literal
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_valid_reg_exp_literal(literal: &str) -> bool {
    let storage = tsrs_scanner::TokenStorage::default();
    let mut scanner = storage.scanner(literal);
    scanner.set_on_error(true);
    if !matches!(scanner.scan(), Kind::SlashToken | Kind::SlashEqualsToken)
        || scanner.re_scan_slash_token(true) != Kind::RegularExpressionLiteral
    {
        return false;
    }
    !scanner.has_errors()
        && !scanner.token_flags().intersects(TokenFlags::Unterminated)
        && scanner.token_end() as usize == literal.len()
}
