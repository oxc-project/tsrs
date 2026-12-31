//! Port of tsgolint's `internal/rules/no_deprecated/no_deprecated.go`.

use std::borrow::Cow;

use rustc_hash::{FxHashMap, FxHashSet};

use tsrs_ast::{self as ast, Kind, Node, NodeFlags, Symbol, SymbolFlags};
use tsrs_checker::{CheckMode, ContextFlags, LiteralValue, ObjectFlags, Type, TypeFlags};
use tsrs_core::{P, json::Value};

use crate::protocol::RuleMessage;
use crate::rule::{Listener, Rule, RuleContext};
use crate::type_matches_specifier::{
    TypeOrValueSpecifier, symbol_matches_specifier_name_and_source, type_matches_some_specifier,
    value_matches_some_specifier,
};
use crate::utils::{intersection_type_parts, union_type_parts};

pub struct NoDeprecated {
    allow: Vec<TypeOrValueSpecifier>,
    deprecations: Deprecations,
}

#[derive(Clone, Default)]
struct Deprecation {
    has_tags: bool,
    deprecated: bool,
    reason: String,
}

#[derive(Default)]
struct Deprecations {
    symbols: FxHashMap<P<Symbol>, Deprecation>,
    accessors: FxHashMap<(P<Symbol>, Kind), Deprecation>,
}

impl Deprecations {
    fn symbol(&mut self, context: &mut RuleContext<'_>, symbol: P<Symbol>) -> Deprecation {
        if let Some(info) = self.symbols.get(&symbol) {
            return info.clone();
        }
        self.symbols.insert(symbol, Deprecation::default());
        let info = self.declarations(context, symbol.declarations());
        self.symbols.insert(symbol, info.clone());
        info
    }

    fn accessor(
        &mut self,
        context: &mut RuleContext<'_>,
        symbol: P<Symbol>,
        kind: Kind,
    ) -> Deprecation {
        if let Some(info) = self.accessors.get(&(symbol, kind)) {
            return info.clone();
        }
        self.accessors.insert((symbol, kind), Deprecation::default());
        let declarations: Vec<_> = symbol
            .declarations()
            .iter()
            .copied()
            .filter(|declaration| declaration.kind() == kind)
            .collect();
        let info = self.declarations(context, &declarations);
        self.accessors.insert((symbol, kind), info.clone());
        info
    }

    /// Ports the tag lookup of TypeScript's `findBaseOfDeclaration`. Returns `None` when no base
    /// type has a member that `declaration` can inherit tags from.
    fn base(
        &mut self,
        context: &mut RuleContext<'_>,
        declaration: P<Node>,
        seen: &mut Vec<P<Symbol>>,
    ) -> Option<Deprecation> {
        let mut container = declaration.parent()?;
        if container.kind() == Kind::Constructor {
            container = container.parent()?;
        }
        let symbol = declaration.symbol()?;
        let class_extends;
        let (extends, implements): (&[P<Node>], &[P<Node>]) =
            if container.kind() == Kind::InterfaceDeclaration {
                (ast::get_heritage_elements(container, Kind::ExtendsKeyword), &[])
            } else if ast::is_class_like(container) {
                class_extends = ast::get_class_extends_heritage_element(container);
                (class_extends.as_slice(), ast::get_implements_heritage_clause_elements(container))
            } else {
                return None;
            };
        let is_static = ast::has_static_modifier(declaration);
        for &super_type_node in extends.iter().chain(implements) {
            let mut base_type = context.checker.get_type_at_location(super_type_node);
            // A class's extends type carries the derived `this` type, and resolving its members
            // instantiates the whole base chain again.
            if base_type.object_flags().intersects(ObjectFlags::Reference)
                && let Some(target) = base_type.target()
            {
                base_type = target;
            }
            if is_static && let Some(base_symbol) = base_type.symbol() {
                base_type = context.checker.get_type_of_symbol_exported(base_symbol);
            }
            let Some(property) = context.checker.get_property_of_type(base_type, symbol.name())
            else {
                continue;
            };
            if seen.contains(&property) {
                continue;
            }
            seen.push(property);
            if ast::is_accessor(declaration) {
                let info = self.accessor(context, property, declaration.kind());
                if info.has_tags {
                    return Some(info);
                }
            } else if property.declarations().len() != 1 {
                continue;
            }
            return Some(self.symbol(context, property));
        }
        None
    }

    /// Ports the deprecation lookup of TypeScript's `getJsDocTagsOfDeclarations`. Declarations
    /// without `JSDoc` tags, or with `@inheritDoc`, also inherit the tags of the member they
    /// override or implement. `has_tags` reports whether any tag was found, which decides whether
    /// accessors fall back to the tags of the whole property.
    fn declarations(
        &mut self,
        context: &mut RuleContext<'_>,
        declarations: &[P<Node>],
    ) -> Deprecation {
        let mut own = Deprecation::default();
        let mut inherit_doc = false;
        for &declaration in declarations {
            if !own.deprecated && context.checker.is_deprecated_declaration(declaration) {
                own = Deprecation {
                    has_tags: true,
                    deprecated: true,
                    reason: jsdoc_deprecation_from_node(declaration),
                };
            }
            for &jsdoc in declaration.jsdoc(None) {
                let Some(tags) = jsdoc.as_jsdoc().tags else {
                    continue;
                };
                for &tag in tags.nodes() {
                    own.has_tags = true;
                    if matches!(tag.tag_name().text(), "inheritDoc" | "inheritdoc") {
                        inherit_doc = true;
                    }
                }
            }
        }
        if own.has_tags && !inherit_doc {
            return own;
        }
        let mut seen = Vec::new();
        let mut inherited = None;
        for &declaration in declarations {
            let Some(info) = self.base(context, declaration, &mut seen) else {
                continue;
            };
            own.has_tags |= info.has_tags;
            if info.deprecated {
                inherited = Some(info.reason);
            }
        }
        if let Some(reason) = inherited {
            return Deprecation { has_tags: true, deprecated: true, reason };
        }
        own
    }
}

fn jsdoc_deprecation_from_node(mut node: P<Node>) -> String {
    while !node.flags().intersects(NodeFlags::PossiblyContainsDeprecatedTag) {
        let Some(parent) = node.parent() else {
            return String::new();
        };
        node = parent;
    }
    for &jsdoc in node.jsdoc(None) {
        let Some(tags) = jsdoc.as_jsdoc().tags else {
            continue;
        };
        for &tag in tags.nodes() {
            if tag.kind() == Kind::JSDocDeprecatedTag {
                let mut text = String::new();
                if let Some(comment) = tag.as_jsdoc_deprecated_tag().comment() {
                    for &part in comment.nodes() {
                        text.push_str(part.text());
                    }
                }
                return text;
            }
        }
    }
    String::new()
}

fn jsdoc_deprecation(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    symbol: Option<P<Symbol>>,
) -> Option<String> {
    let info = deprecations.symbol(context, symbol?);
    info.deprecated.then_some(info.reason)
}

fn search_aliases(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    symbol: Option<P<Symbol>>,
    check_target: bool,
) -> Option<String> {
    let mut symbol = symbol?;
    if !symbol.flags().intersects(SymbolFlags::Alias) {
        return if check_target {
            jsdoc_deprecation(context, deprecations, Some(symbol))
        } else {
            None
        };
    }
    let target = context.checker.get_aliased_symbol(symbol);
    // A circular alias chain (for example `export { x } from './a'` in a.ts) never reaches nil or
    // the target, so stop at the first alias that has been visited.
    let mut visited = FxHashSet::default();
    while symbol.flags().intersects(SymbolFlags::Alias) && visited.insert(symbol) {
        if let Some(reason) = jsdoc_deprecation(context, deprecations, Some(symbol)) {
            return Some(reason);
        }
        if tsrs_checker::Checker::get_declaration_of_alias_symbol(symbol).is_none() {
            break;
        }
        let Some(next) = context.checker.get_immediate_aliased_symbol(symbol) else {
            break;
        };
        symbol = next;
        if check_target && symbol == target {
            return jsdoc_deprecation(context, deprecations, Some(symbol));
        }
    }
    None
}

fn is_node_callee_of_parent(node: P<Node>) -> bool {
    let Some(parent) = ast::walk_up_parenthesized_expressions(node.parent()) else {
        return false;
    };
    match parent.kind() {
        Kind::NewExpression | Kind::CallExpression => {
            parent.expression().map(ast::skip_parentheses) == Some(node)
        }
        Kind::TaggedTemplateExpression => {
            ast::skip_parentheses(parent.as_tagged_template_expression().tag) == node
        }
        Kind::JsxOpeningElement => parent.as_jsx_opening_element().tag_name == node,
        Kind::JsxSelfClosingElement => parent.as_jsx_self_closing_element().tag_name == node,
        _ => false,
    }
}

fn get_call_like_node(mut node: P<Node>) -> Option<P<Node>> {
    while let Some(parent) = node.parent() {
        if parent.kind() != Kind::PropertyAccessExpression
            || parent.as_property_access_expression().name() != node
        {
            break;
        }
        node = parent;
    }
    is_node_callee_of_parent(node).then_some(node)
}

fn call_like_deprecation_for_symbol(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    node: P<Node>,
    symbol: Option<P<Symbol>>,
) -> Option<String> {
    let parent = ast::walk_up_parenthesized_expressions(node.parent())?;
    let signature = context.checker.get_resolved_signature(parent, None, CheckMode::Normal);
    let declaration = signature.declaration();
    if let Some(declaration) = declaration {
        let info = deprecations.declarations(context, &[declaration]);
        if info.deprecated {
            return Some(info.reason);
        }
    }
    let symbol = symbol?;
    let aliased = if symbol.flags().intersects(SymbolFlags::Alias) {
        Some(context.checker.get_aliased_symbol(symbol))
    } else {
        Some(symbol)
    };
    let kind = aliased
        .and_then(|symbol| symbol.declarations().first().map(|node| node.kind()))
        .unwrap_or(Kind::Unknown);
    if matches!(kind, Kind::MethodDeclaration | Kind::FunctionDeclaration | Kind::MethodSignature) {
        search_aliases(context, deprecations, Some(symbol), false).or_else(|| {
            if declaration.is_none() {
                jsdoc_deprecation(context, deprecations, aliased)
            } else {
                None
            }
        })
    } else {
        search_aliases(context, deprecations, Some(symbol), true)
    }
}

fn constituent_deprecation(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    constituents: &[P<Type>],
    name: &str,
) -> Option<(P<Type>, P<Symbol>, String)> {
    constituents.iter().find_map(|&constituent| {
        let property = context.checker.get_property_of_type(constituent, name)?;
        search_aliases(context, deprecations, Some(property), true)
            .map(|reason| (constituent, property, reason))
    })
}

/// Like `constituent_deprecation`, for a property of `literal`. Inference can put the literal's
/// own type in its contextual type (`P` in `declare function f<P>(props: P)`). A `@deprecated` tag
/// on the literal's own property is on the declaration itself, so only other declarations count.
fn contextual_deprecation(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    literal: P<Node>,
    constituents: &[P<Type>],
    name: &str,
) -> Option<(P<Type>, P<Symbol>, String)> {
    constituents.iter().find_map(|&constituent| {
        let property = context.checker.get_property_of_type(constituent, name)?;
        let in_literal = |declaration: &P<Node>| declaration.parent() == Some(literal);
        let declarations = property.declarations();
        let reason = if declarations.iter().any(in_literal) {
            let others: Vec<_> = declarations
                .iter()
                .copied()
                .filter(|declaration| !in_literal(declaration))
                .collect();
            let info = deprecations.declarations(context, &others);
            info.deprecated.then_some(info.reason)?
        } else {
            search_aliases(context, deprecations, Some(property), true)?
        };
        Some((constituent, property, reason))
    })
}

fn jsx_attribute_deprecation(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    element: P<Node>,
    name: &str,
) -> Option<String> {
    let tag = match element.kind() {
        Kind::JsxSelfClosingElement => element.as_jsx_self_closing_element().tag_name,
        Kind::JsxOpeningElement => element.as_jsx_opening_element().tag_name,
        _ => return None,
    };
    let t = context.checker.get_contextual_type(tag, ContextFlags::None)?;
    constituent_deprecation(context, deprecations, union_type_parts(&t), name)
        .map(|(_, _, reason)| reason)
}

fn literal_name(t: P<Type>) -> Option<Cow<'static, str>> {
    match t.as_literal_type().value()? {
        LiteralValue::String(text) => Some(Cow::Borrowed(text)),
        LiteralValue::Number(value) => Some(Cow::Owned(value.to_string())),
        LiteralValue::BigInt(value) => Some(Cow::Owned(format!("{value}n"))),
        LiteralValue::Boolean(value) => Some(Cow::Borrowed(if value { "true" } else { "false" })),
    }
}

fn object_literal_property_name(
    context: &mut RuleContext<'_>,
    mut name: P<Node>,
) -> Option<Cow<'static, str>> {
    if name.kind() == Kind::ComputedPropertyName {
        name = name.as_computed_property_name().expression;
        if matches!(name.kind(), Kind::StringLiteral | Kind::NumericLiteral | Kind::BigIntLiteral) {
            return Some(Cow::Borrowed(name.text()));
        }
        let t = context.checker.get_type_at_location(name);
        return if t.flags().intersects(
            TypeFlags::StringLiteral | TypeFlags::NumberLiteral | TypeFlags::BigIntLiteral,
        ) {
            literal_name(t)
        } else {
            None
        };
    }
    matches!(
        name.kind(),
        Kind::Identifier
            | Kind::PrivateIdentifier
            | Kind::StringLiteral
            | Kind::NumericLiteral
            | Kind::BigIntLiteral
    )
    .then(|| Cow::Borrowed(name.text()))
}

fn binding_pattern_source_type(
    context: &mut RuleContext<'_>,
    mut current: Option<P<Node>>,
) -> Option<P<Type>> {
    while let Some(node) = current {
        match node.kind() {
            Kind::VariableDeclaration => {
                return node.initializer().map(|node| context.checker.get_type_at_location(node));
            }
            Kind::Parameter => return Some(context.checker.get_type_at_location(node)),
            Kind::BindingElement => {
                let element = node.as_binding_element();
                let source = binding_pattern_source_type(context, node.parent())?;
                let name = if let Some(property) = element.property_name() {
                    if property.kind() == Kind::ComputedPropertyName {
                        return None;
                    }
                    property.text()
                } else {
                    let name = element.name()?;
                    if matches!(name.kind(), Kind::ObjectBindingPattern | Kind::ArrayBindingPattern)
                    {
                        return None;
                    }
                    name.text()
                };
                if name.is_empty() {
                    return None;
                }
                let property = context.checker.get_property_of_type(source, name)?;
                return context.checker.get_type_of_symbol_at_location(property, Some(node));
            }
            Kind::ArrayBindingPattern => {
                let source = binding_pattern_source_type(context, node.parent())?;
                return if let Some(property) = context.checker.get_property_of_type(source, "0") {
                    context.checker.get_type_of_symbol_at_location(property, Some(node))
                } else {
                    Some(source)
                };
            }
            _ => {}
        }
        current = node.parent();
    }
    None
}

fn shorthand_property_deprecation(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    node: P<Node>,
    source: P<Type>,
    name: &str,
) -> Option<String> {
    let property = context.checker.get_property_of_type(source, name);
    let symbol = context.checker.get_symbol_at_location_exported(node);
    search_aliases(context, deprecations, symbol, true)
        .or_else(|| jsdoc_deprecation(context, deprecations, property))
        .or_else(|| jsdoc_deprecation(context, deprecations, symbol))
        .or_else(|| {
            let declaration = symbol?.value_declaration()?;
            let value_symbol =
                context.checker.get_shorthand_assignment_value_symbol(Some(declaration));
            search_aliases(context, deprecations, value_symbol, true)
        })
}

fn deprecation_reason(
    context: &mut RuleContext<'_>,
    deprecations: &mut Deprecations,
    node: P<Node>,
) -> Option<String> {
    if let Some(callee) = get_call_like_node(node) {
        let symbol = context.checker.get_symbol_at_location_exported(callee);
        return call_like_deprecation_for_symbol(context, deprecations, callee, symbol);
    }
    if let Some(parent) = node.parent()
        && node.kind() != Kind::SuperKeyword
    {
        if parent.kind() == Kind::JsxAttribute
            && let Some(element) = parent.parent().and_then(|attributes| attributes.parent())
        {
            return jsx_attribute_deprecation(context, deprecations, element, node.text());
        }
        // Handle shorthand BindingElement in object destructuring: `const { b } = a`.
        // Renamed property keys resolve to the destructured property via
        // `get_symbol_at_location_exported` below, while array/renamed/rest binding names are
        // filtered out by `is_declaration` above.
        if parent.kind() == Kind::BindingElement
            && let Some(pattern) = parent.parent()
            && parent.as_binding_element().name() == Some(node)
        {
            let source = binding_pattern_source_type(context, Some(pattern))
                .unwrap_or_else(|| context.checker.get_type_at_location(pattern));
            return constituent_deprecation(
                context,
                deprecations,
                union_type_parts(&source),
                node.text(),
            )
            .map(|(_, _, reason)| reason);
        }
        if parent.kind() == Kind::ShorthandPropertyAssignment
            && let Some(object) = parent.parent()
        {
            let source = context.checker.get_type_at_location(object);
            if let Some(reason) =
                shorthand_property_deprecation(context, deprecations, node, source, node.text())
            {
                return Some(reason);
            }
        }
    }
    let symbol = context.checker.get_symbol_at_location_exported(node);
    search_aliases(context, deprecations, symbol, true)
}

fn is_declaration(node: P<Node>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        Kind::BindingElement => {
            let element = parent.as_binding_element();
            // Array binding elements only declare locals, and renamed or rest object
            // binding elements declare locals on their `name()`. Shorthand object binding
            // elements also represent property reads, so they are handled separately.
            parent.parent().is_some_and(|pattern| {
                element.name() == Some(node)
                    && (pattern.kind() == Kind::ArrayBindingPattern
                        || element.property_name().is_some()
                        || element.dot_dot_dot_token().is_some())
            })
        }
        Kind::ClassExpression
        | Kind::VariableDeclaration
        | Kind::EnumMember
        | Kind::ClassDeclaration
        | Kind::MethodDeclaration
        | Kind::PropertyDeclaration
        | Kind::GetAccessor
        | Kind::SetAccessor
        | Kind::Parameter
        | Kind::ImportEqualsDeclaration => parent.name() == Some(node),
        Kind::PropertyAssignment => {
            parent.initializer() != Some(node)
                && parent
                    .parent()
                    .is_some_and(|object| object.kind() == Kind::ObjectLiteralExpression)
        }
        Kind::FunctionDeclaration
        | Kind::FunctionExpression
        | Kind::EnumDeclaration
        | Kind::InterfaceDeclaration
        | Kind::ModuleDeclaration
        | Kind::MethodSignature
        | Kind::PropertySignature
        | Kind::TypeAliasDeclaration
        | Kind::TypeParameter => true,
        _ => false,
    }
}

fn is_inside_import(mut current: Option<P<Node>>) -> bool {
    while let Some(node) = current {
        match node.kind() {
            Kind::ImportDeclaration => return true,
            Kind::SourceFile | Kind::Block | Kind::FunctionDeclaration | Kind::ClassDeclaration => {
                return false;
            }
            _ => current = node.parent(),
        }
    }
    false
}

fn report(context: &mut RuleContext<'_>, node: P<Node>, name: &str, reason: &str) {
    let (id, description) = if reason.is_empty() {
        ("deprecated", format!("`{name}` is deprecated."))
    } else {
        ("deprecatedWithReason", format!("`{name}` is deprecated. {}", reason.trim()))
    };
    context.report_node(node, RuleMessage { id: id.into(), description, ..Default::default() });
}

impl NoDeprecated {
    pub fn new(options: &Value) -> Result<Self, String> {
        let object = match options {
            Value::Null => None,
            Value::Object(object) => Some(object),
            _ => return Err("no-deprecated: options must be an object".into()),
        };
        let allow = match object.and_then(|object| object.get("allow")) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(values)) => {
                values.iter().map(TypeOrValueSpecifier::new).collect::<Result<_, _>>()?
            }
            _ => return Err("no-deprecated: allow must be an array".into()),
        };
        Ok(Self { allow, deprecations: Deprecations::default() })
    }

    fn check_identifier(&mut self, context: &mut RuleContext<'_>, node: P<Node>) {
        if is_declaration(node) || is_inside_import(Some(node)) {
            return;
        }
        let Some(reason) = deprecation_reason(context, &mut self.deprecations, node) else {
            return;
        };
        if !self.allow.is_empty() {
            let t = context.checker.get_type_at_location(node);
            if type_matches_some_specifier(t, &self.allow, context.program)
                || value_matches_some_specifier(node, &self.allow, context.program, context.checker)
            {
                return;
            }
        }
        let name = if node.kind() == Kind::SuperKeyword { "super" } else { node.text() };
        report(context, node, name, &reason);
    }

    fn check_object_literal_property(&mut self, context: &mut RuleContext<'_>, node: P<Node>) {
        let Some(parent) =
            node.parent().filter(|parent| parent.kind() == Kind::ObjectLiteralExpression)
        else {
            return;
        };
        let Some(name_node) = node.name() else {
            return;
        };
        let Some(name) = object_literal_property_name(context, name_node) else {
            return;
        };
        let Some(contextual) = context.checker.get_contextual_type(parent, ContextFlags::None)
        else {
            return;
        };
        // An object literal can't satisfy a primitive constituent, nor an intersection with a
        // primitive such as `string & Props`, whose apparent type can have unrelated deprecated
        // members such as `String#link`.
        let mut constituents: Vec<_> = union_type_parts(&contextual)
            .iter()
            .copied()
            .filter(|t| {
                !intersection_type_parts(t)
                    .iter()
                    .any(|part| part.flags().intersects(TypeFlags::Primitive))
            })
            .collect();
        let mut found =
            contextual_deprecation(context, &mut self.deprecations, parent, &constituents, &name);
        // Inference merges the types of sibling values: `each([legacy, { code: 500 }])` gives the
        // literal the contextual type `Legacy | { code: number }`, even though it isn't a `Legacy`.
        // Narrow to the constituents the literal is comparable to, or keep all of them if none
        // match. Use comparability instead of assignability so a literal with `kind: 'a' | 'b'`
        // still matches both `{ kind: 'a' }` and `{ kind: 'b' }`.
        if let Some((deprecated, ..)) = found
            && constituents.len() > 1
        {
            let literal_type = context.checker.get_type_at_location(parent);
            // Strip freshness so excess properties don't rule out a constituent. Spreading a union
            // gives a union of fresh types.
            let literal_types: Vec<_> = union_type_parts(&literal_type)
                .iter()
                .map(|&t| context.checker.get_regular_type_of_object_literal(t))
                .collect();
            let mut is_candidate = |constituent| {
                literal_types.iter().any(|&t| context.checker.is_type_comparable_to(t, constituent))
            };
            if !is_candidate(deprecated) {
                constituents.retain(|&t| is_candidate(t));
                if !constituents.is_empty() {
                    found = contextual_deprecation(
                        context,
                        &mut self.deprecations,
                        parent,
                        &constituents,
                        &name,
                    );
                }
            }
        }
        let Some((constituent, property, reason)) = found else {
            return;
        };
        if !self.allow.is_empty() {
            let name_type = context.checker.get_type_at_location(name_node);
            if type_matches_some_specifier(constituent, &self.allow, context.program)
                || type_matches_some_specifier(name_type, &self.allow, context.program)
                || self.allow.iter().any(|specifier| {
                    symbol_matches_specifier_name_and_source(
                        Some(property),
                        &name,
                        specifier,
                        context.program,
                    )
                })
            {
                return;
            }
        }
        report(context, name_node, if name.is_empty() { "\"\"" } else { &name }, &reason);
    }

    fn check_element_access(&mut self, context: &mut RuleContext<'_>, node: P<Node>) {
        let element = node.as_element_access_expression();
        let t = context.checker.get_type_at_location(element.argument_expression);
        if !t.flags().intersects(
            TypeFlags::StringLiteral | TypeFlags::NumberLiteral | TypeFlags::BigIntLiteral,
        ) {
            return;
        }
        let object = context.checker.get_type_at_location(element.expression);
        let Some(name) = literal_name(t) else {
            return;
        };
        let constituents = union_type_parts(&object);
        let (constituent, property, reason) = if is_node_callee_of_parent(node) {
            let mut found_property = false;
            let mut found = None;
            for &c in constituents {
                let Some(prop) = context.checker.get_property_of_type(c, &name) else {
                    continue;
                };
                found_property = true;
                if let Some(reason) = call_like_deprecation_for_symbol(
                    context,
                    &mut self.deprecations,
                    node,
                    Some(prop),
                ) {
                    found = Some((Some(c), Some(prop), reason));
                    break;
                }
            }
            if let Some(result) = found {
                result
            } else if !found_property {
                let Some(reason) =
                    call_like_deprecation_for_symbol(context, &mut self.deprecations, node, None)
                else {
                    return;
                };
                (None, None, reason)
            } else {
                return;
            }
        } else {
            let Some((c, prop, reason)) =
                constituent_deprecation(context, &mut self.deprecations, constituents, &name)
            else {
                return;
            };
            (Some(c), Some(prop), reason)
        };
        if !self.allow.is_empty() {
            let access_type = context.checker.get_type_at_location(node);
            let property_symbol = property.map(|symbol| {
                if symbol.flags().intersects(SymbolFlags::Alias) {
                    context.checker.get_aliased_symbol(symbol)
                } else {
                    symbol
                }
            });
            let property_allowed = self.allow.iter().any(|specifier| {
                if property_symbol.is_some() {
                    symbol_matches_specifier_name_and_source(
                        property_symbol,
                        &name,
                        specifier,
                        context.program,
                    )
                } else {
                    specifier.matches_name_specifier(&name)
                }
            });
            if constituent.is_some_and(|constituent| {
                type_matches_some_specifier(constituent, &self.allow, context.program)
            }) || type_matches_some_specifier(access_type, &self.allow, context.program)
                || property_allowed
            {
                return;
            }
        }
        report(context, element.argument_expression, &name, &reason);
    }
}

impl Rule for NoDeprecated {
    fn listens_to(&self, listener: Listener) -> bool {
        matches!(
            listener,
            Listener::Enter(
                Kind::Identifier
                    | Kind::ElementAccessExpression
                    | Kind::PropertyAssignment
                    | Kind::ShorthandPropertyAssignment
                    | Kind::MethodDeclaration
                    | Kind::GetAccessor
                    | Kind::SetAccessor
                    | Kind::PrivateIdentifier
                    | Kind::SuperKeyword
            )
        )
    }

    fn visit(&mut self, _: Listener, node: P<Node>, context: &mut RuleContext<'_>) {
        match node.kind() {
            Kind::Identifier => {
                let Some(parent) = node.parent() else {
                    return;
                };
                if matches!(
                    parent.kind(),
                    Kind::JsxClosingElement | Kind::ExportDeclaration | Kind::NamespaceExport
                ) {
                    return;
                }
                if let Some(access) = ast::walk_up_parenthesized_expressions(Some(parent))
                    && access.kind() == Kind::ElementAccessExpression
                    && ast::skip_parentheses(
                        access.as_element_access_expression().argument_expression,
                    ) == node
                {
                    return;
                }
                if parent.kind() == Kind::ExportSpecifier {
                    if parent.as_export_specifier().property_name == Some(node) {
                        return;
                    }
                    if parent.jsdoc(None).iter().any(|jsdoc| {
                        jsdoc.as_jsdoc().tags.is_some_and(|tags| {
                            tags.nodes().iter().any(|tag| tag.kind() == Kind::JSDocDeprecatedTag)
                        })
                    }) {
                        return;
                    }
                }
                self.check_identifier(context, node);
            }
            Kind::ElementAccessExpression => self.check_element_access(context, node),
            Kind::PropertyAssignment
            | Kind::ShorthandPropertyAssignment
            | Kind::MethodDeclaration
            | Kind::GetAccessor
            | Kind::SetAccessor => self.check_object_literal_property(context, node),
            Kind::PrivateIdentifier | Kind::SuperKeyword => self.check_identifier(context, node),
            _ => unreachable!("no-deprecated listener"),
        }
    }
}
