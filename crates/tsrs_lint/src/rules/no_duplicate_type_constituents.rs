//! Port of tsgolint's `internal/rules/no_duplicate_type_constituents/no_duplicate_type_constituents.go`.

use rustc_hash::FxHashMap;
use tsrs_ast::{self as ast, Kind, Node};
use tsrs_checker::{Type, TypeFlags};
use tsrs_core::{P, TextRange, json::Value};

use crate::protocol::{Diagnostic, Fix, LabeledRange, Range, RuleMessage};
use crate::rule::{Listener, Rule, ScopedRuleContext, trim_node_range};

pub struct NoDuplicateTypeConstituents {
    ignore_intersections: bool,
    ignore_unions: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnionOrIntersection {
    Union,
    Intersection,
}

impl UnionOrIntersection {
    fn kind(self) -> Kind {
        match self {
            Self::Union => Kind::UnionType,
            Self::Intersection => Kind::IntersectionType,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Union => "Union",
            Self::Intersection => "Intersection",
        }
    }
}

fn type_nodes<'db>(node: P<'db, Node<'db>>) -> &'db [P<'db, Node<'db>>] {
    if node.kind() == Kind::UnionType {
        node.as_union_type_node().types().nodes()
    } else {
        node.as_intersection_type_node().types().nodes()
    }
}

fn unwinded_parent_type<'db>(mut node: P<'db, Node<'db>>, kind: Kind) -> Option<P<'db, Node<'db>>> {
    loop {
        node = node.parent()?;
        if node.kind() == kind {
            return Some(node);
        }
        if node.kind() != Kind::ParenthesizedType {
            return None;
        }
    }
}

fn remove_range(range: Range) -> Fix {
    Fix { range, text: String::new() }
}

fn source_range(range: TextRange) -> Range {
    Range { pos: range.source_pos().unwrap(), end: range.source_end().unwrap() }
}

fn unwrap_single_constituent<'db>(mut node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
    loop {
        match node.kind() {
            Kind::ParenthesizedType => node = node.as_parenthesized_type_node().type_,
            Kind::UnionType | Kind::IntersectionType => {
                if let [single] = type_nodes(node) {
                    node = *single;
                    continue;
                }
                return node;
            }
            _ => return node,
        }
    }
}

fn fixes<'db>(
    context: &ScopedRuleContext<'db, '_, '_>,
    constituent: P<'db, Node<'db>>,
    inner: P<'db, Node<'db>>,
    inner_range: Range,
    kind: UnionOrIntersection,
) -> Vec<Fix> {
    let parent = unwinded_parent_type(constituent, kind.kind()).unwrap();
    let constituent_pos = constituent.pos().expect_source("parsed lint node");
    let scan_start = type_nodes(parent)
        .iter()
        .map(|sibling| sibling.end().expect_source("parsed lint node"))
        .take_while(|&end| end <= constituent_pos)
        .last()
        .unwrap_or_else(|| parent.pos().expect_source("parsed lint node"));
    let storage = tsrs_scanner::TokenStorage::default();
    let mut scanner = storage.scanner_for_source_file(&context.source_file, scan_start);
    let mut found_before = false;
    let mut previous_start = 0;
    let mut bracket_before_tokens = Vec::new();
    while scanner.token_start() < constituent_pos {
        if matches!(scanner.token(), Kind::AmpersandToken | Kind::BarToken) {
            found_before = true;
            previous_start = scanner.token_start();
            bracket_before_tokens.clear();
        } else if scanner.token() == Kind::OpenParenToken {
            bracket_before_tokens.push(source_range(scanner.token_range()));
        }
        scanner.scan();
    }
    let mut fixes = vec![remove_range(inner_range)];
    let mut wrapper = constituent;
    while wrapper != inner {
        let range = trim_node_range(context.source_file, wrapper);
        match wrapper.kind() {
            Kind::ParenthesizedType => {
                fixes.push(remove_range(Range { pos: range.pos, end: range.pos + 1 }));
                fixes.push(remove_range(Range { pos: range.end - 1, end: range.end }));
                wrapper = wrapper.as_parenthesized_type_node().type_;
            }
            Kind::UnionType | Kind::IntersectionType => {
                fixes.push(remove_range(Range { pos: range.pos, end: range.pos + 1 }));
                wrapper = type_nodes(wrapper)[0];
            }
            _ => unreachable!(
                "unwrap_single_constituent only unwraps parens, unions, and intersections"
            ),
        }
    }
    if found_before {
        fixes.push(remove_range(Range { pos: previous_start, end: previous_start + 1 }));
        for &range in &bracket_before_tokens {
            fixes.push(remove_range(range));
        }
        scanner.reset_pos(constituent.end().expect_source("parsed lint node"));
        for _ in &bracket_before_tokens {
            scanner.scan();
            assert_eq!(
                scanner.token(),
                Kind::CloseParenToken,
                "expected next scanned token to be ')'"
            );
            fixes.push(remove_range(source_range(scanner.token_range())));
        }
    } else {
        scanner.reset_pos(constituent.end().expect_source("parsed lint node"));
        let mut closing_parens_count = 0;
        loop {
            scanner.scan();
            assert!(
                scanner.token_start() < parent.end().expect_source("parsed lint node"),
                "couldn't find '&' or '|' token"
            );
            if matches!(scanner.token(), Kind::AmpersandToken | Kind::BarToken) {
                fixes.push(remove_range(source_range(scanner.token_range())));
                break;
            }
            assert_eq!(
                scanner.token(),
                Kind::CloseParenToken,
                "expected next scanned token to be ')'"
            );
            closing_parens_count += 1;
            fixes.push(remove_range(source_range(scanner.token_range())));
        }
        let mut opening_parens = Vec::with_capacity(closing_parens_count);
        scanner.reset_pos(parent.pos().expect_source("parsed lint node"));
        for _ in 0..closing_parens_count {
            scanner.scan();
            if scanner.token() == Kind::OpenParenToken {
                if opening_parens.len() < closing_parens_count {
                    opening_parens.push(source_range(scanner.token_range()));
                }
            } else {
                opening_parens.clear();
            }
            if scanner.token_start() == constituent.pos().expect_source("parsed lint node") {
                assert_eq!(
                    opening_parens.len(),
                    closing_parens_count,
                    "expected to find opening parens"
                );
                break;
            }
            for &range in &opening_parens {
                fixes.push(remove_range(range));
            }
        }
    }
    fixes
}

fn report<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    with_fix: bool,
    kind: UnionOrIntersection,
    message: RuleMessage,
    constituent: P<'db, Node<'db>>,
    first: Option<P<'db, Node<'db>>>,
) {
    let labeled_ranges = first.map_or_else(Vec::new, |first| {
        let range = trim_node_range(context.source_file, first);
        let text = &context.source_file.text()[range.pos as usize..range.end as usize];
        vec![LabeledRange { label: format!("Type '{text}' is first declared here."), range }]
    });
    let inner = unwrap_single_constituent(constituent);
    let inner_range = trim_node_range(context.source_file, inner);
    let fixes = if with_fix && context.options.fix {
        fixes(context, constituent, inner, inner_range, kind)
    } else {
        Vec::new()
    };
    let range =
        Range { pos: inner_range.pos, end: trim_node_range(context.source_file, constituent).end };
    context.report_diagnostic(Diagnostic {
        range: Some(range),
        message,
        labeled_ranges,
        fixes,
        ..Default::default()
    });
}

fn skip_parentheses<'db>(mut node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
    loop {
        node = match node.kind() {
            Kind::ParenthesizedType => node.as_parenthesized_type_node().type_,
            Kind::ParenthesizedExpression => node.expression().unwrap(),
            _ => return node,
        };
    }
}

fn is_same_ast_node<'db>(a: P<'db, Node<'db>>, b: P<'db, Node<'db>>) -> bool {
    let a = skip_parentheses(a);
    let b = skip_parentheses(b);
    if a.kind() != b.kind() {
        return false;
    }
    match a.kind() {
        Kind::Identifier
        | Kind::PrivateIdentifier
        | Kind::StringLiteral
        | Kind::NumericLiteral
        | Kind::BigIntLiteral
        | Kind::NoSubstitutionTemplateLiteral
        | Kind::TemplateHead
        | Kind::TemplateMiddle
        | Kind::TemplateTail
        | Kind::RegularExpressionLiteral => return a.text() == b.text(),
        Kind::TypeOperator => {
            if a.as_type_operator_node().operator != b.as_type_operator_node().operator {
                return false;
            }
        }
        Kind::ImportType => {
            if a.as_import_type_node().is_type_of != b.as_import_type_node().is_type_of {
                return false;
            }
        }
        Kind::PrefixUnaryExpression => {
            if a.as_prefix_unary_expression().operator != b.as_prefix_unary_expression().operator {
                return false;
            }
        }
        Kind::PostfixUnaryExpression => {
            if a.as_postfix_unary_expression().operator != b.as_postfix_unary_expression().operator
            {
                return false;
            }
        }
        Kind::TypeParameter => {
            let (a, b) = (a.as_type_parameter_declaration(), b.as_type_parameter_declaration());
            if a.constraint.is_some() != b.constraint.is_some()
                || a.default_type.is_some() != b.default_type.is_some()
            {
                return false;
            }
        }
        Kind::MappedType => {
            let (a, b) = (a.as_mapped_type_node(), b.as_mapped_type_node());
            if a.name_type.is_some() != b.name_type.is_some()
                || a.type_.is_some() != b.type_.is_some()
            {
                return false;
            }
        }
        _ => {}
    }
    let mut a_children = Vec::new();
    a.for_each_child(&mut |child| {
        a_children.push(child);
        false
    });
    let mut index = 0;
    let mismatch = b.for_each_child(&mut |child| {
        let same = a_children.get(index).is_some_and(|&a_child| is_same_ast_node(a_child, child));
        index += 1;
        !same
    });
    !mismatch && index == a_children.len()
}

fn report_duplicate<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    with_fix: bool,
    kind: UnionOrIntersection,
    constituent: P<'db, Node<'db>>,
    previous: P<'db, Node<'db>>,
) {
    let text = &context.source_file.text()[previous.pos().expect_source("parsed lint node") as usize
        ..previous.end().expect_source("parsed lint node") as usize];
    let message = RuleMessage {
        id: "duplicate".into(),
        description: format!("{} type constituent is duplicated with {text}.", kind.name()),
        ..Default::default()
    };
    report(context, with_fix, kind, message, constituent, Some(previous));
}

fn unwrap_nested_constituents<'db>(
    mut node: P<'db, Node<'db>>,
    kind: UnionOrIntersection,
) -> Option<&'db [P<'db, Node<'db>>]> {
    loop {
        let without_parens = ast::skip_type_parentheses(node);
        if without_parens.kind() != kind.kind() {
            return None;
        }
        let types = type_nodes(without_parens);
        if let [single] = types {
            node = *single;
            continue;
        }
        return Some(types);
    }
}

fn has_non_undefined_constituent<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
) -> bool {
    let node = ast::skip_type_parentheses(node);
    if node.kind() == Kind::UnionType {
        return node
            .as_union_type_node()
            .types()
            .nodes()
            .iter()
            .any(|&child| has_non_undefined_constituent(context, child));
    }
    let t = context.checker.get_type_at_location(node);
    !t.flags().intersects(TypeFlags::Undefined)
}

fn check_duplicate_recursively<'db, 'cx>(
    context: &mut ScopedRuleContext<'db, 'cx, '_>,
    with_fix: bool,
    kind: UnionOrIntersection,
    constituent: P<'db, Node<'db>>,
    unique_constituents: &mut Vec<P<'db, Node<'db>>>,
    cached_types: &mut FxHashMap<P<'cx, Type<'db, 'cx>>, P<'db, Node<'db>>>,
    optional_parameter: bool,
) -> bool {
    if let Some(&previous) =
        unique_constituents.iter().find(|&&unique| is_same_ast_node(unique, constituent))
    {
        report_duplicate(context, with_fix, kind, constituent, previous);
        return with_fix;
    }
    let t = context.checker.get_type_at_location(constituent);
    if t.flags().intersects(TypeFlags::Intrinsic)
        && t.as_intrinsic_type().intrinsic_name() == "error"
    {
        return false;
    }
    if let Some(&previous) = cached_types.get(&t) {
        report_duplicate(context, with_fix, kind, constituent, previous);
        return with_fix;
    }
    if let Some(types) = unwrap_nested_constituents(constituent, kind) {
        let mut all_previous_removed = true;
        for (index, &child) in types.iter().enumerate() {
            if !check_duplicate_recursively(
                context,
                index < types.len() - 1 || !all_previous_removed,
                kind,
                child,
                unique_constituents,
                cached_types,
                optional_parameter,
            ) {
                all_previous_removed = false;
            }
        }
        cached_types.entry(t).or_insert(constituent);
        unique_constituents.push(constituent);
        return false;
    }
    let removed = if optional_parameter && t.flags().intersects(TypeFlags::Undefined) {
        report(
            context,
            with_fix,
            UnionOrIntersection::Union,
            RuleMessage {
                id: "unnecessary".into(),
                description: "Explicit undefined is unnecessary on an optional parameter.".into(),
                ..Default::default()
            },
            constituent,
            None,
        );
        with_fix
    } else {
        false
    };
    cached_types.insert(t, constituent);
    unique_constituents.push(constituent);
    removed
}

impl NoDuplicateTypeConstituents {
    pub fn new(options: &Value) -> Result<Self, String> {
        let object = match options {
            Value::Null => None,
            Value::Object(object) => Some(object),
            _ => return Err("no-duplicate-type-constituents: options must be an object".into()),
        };
        let boolean = |name: &str| match object.and_then(|object| object.get(name)) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(value)) => Ok(*value),
            _ => Err(format!("no-duplicate-type-constituents: {name} must be a boolean")),
        };
        Ok(Self {
            ignore_intersections: boolean("ignoreIntersections")?,
            ignore_unions: boolean("ignoreUnions")?,
        })
    }
}

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for NoDuplicateTypeConstituents {
    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::IntersectionType) && !self.ignore_intersections
            || listener == Listener::Enter(Kind::UnionType) && !self.ignore_unions
    }

    fn visit(
        &mut self,
        _: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        if unwinded_parent_type(node, node.kind()).is_some() {
            return;
        }
        let kind = if node.kind() == Kind::IntersectionType {
            UnionOrIntersection::Intersection
        } else {
            UnionOrIntersection::Union
        };
        let optional_parameter = kind == UnionOrIntersection::Union
            && ast::walk_up_parenthesized_types(node.parent()).is_some_and(|parent| {
                parent.kind() == Kind::Parameter
                    && parent.as_parameter_declaration().question_token().is_some()
                    && !parent
                        .parent()
                        .is_some_and(|owner| ast::is_parameter_property_declaration(parent, owner))
            })
            && has_non_undefined_constituent(context, node);
        let mut cached_types = FxHashMap::default();
        let mut unique_constituents = Vec::new();
        let types = type_nodes(node);
        let mut all_previous_removed = true;
        for (index, &constituent) in types.iter().enumerate() {
            if !check_duplicate_recursively(
                context,
                index < types.len() - 1 || !all_previous_removed,
                kind,
                constituent,
                &mut unique_constituents,
                &mut cached_types,
                optional_parameter,
            ) {
                all_previous_removed = false;
            }
        }
    }
}
