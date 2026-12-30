//! Port of tsgolint's `internal/rules/consistent_return/consistent_return.go`.

use rustc_hash::FxHashSet;

use tsrs_ast::{self as ast, FunctionFlags, Kind, Node, NodeFlags, SourceFile};
use tsrs_checker::{Checker, ObjectFlags, SignatureKind, Type, TypeFlags};
use tsrs_core::P;
use tsrs_core::json::Value;

use crate::protocol::{Range, RuleMessage};
use crate::rule::{Listener, Rule, ScopedRuleContext, trim_node_range};
use crate::utils::{is_thenable_type, union_type_parts};

#[derive(Clone, Copy)]
enum MessageId {
    MissingReturn,
    MissingReturnValue,
    UnexpectedReturnValue,
}

impl MessageId {
    fn message(self, function_name_with_kind: &str) -> RuleMessage {
        let (id, description) = match self {
            Self::MissingReturn => (
                "missingReturn",
                format!("Expected to return a value at the end of {function_name_with_kind}."),
            ),
            Self::MissingReturnValue => (
                "missingReturnValue",
                format!("{function_name_with_kind} expected a return value."),
            ),
            Self::UnexpectedReturnValue => (
                "unexpectedReturnValue",
                format!("{function_name_with_kind} expected no return value."),
            ),
        };
        RuleMessage { id: id.into(), description, help: String::new() }
    }
}

struct FunctionState<'db> {
    node: P<'db, Node<'db>>,
    upper: Option<Box<FunctionState<'db>>>,
    has_return: bool,
    has_return_value: bool,
    allows_void_return: bool,
    function_name_with_kind: String,
    message_id: Option<MessageId>,
}

fn get_function_name_with_kind<'db>(
    source_file: P<'db, SourceFile<'db>>,
    node: P<'db, Node<'db>>,
) -> String {
    let prefix = if ast::get_function_flags(Some(node)).intersects(FunctionFlags::Async) {
        "Async function"
    } else {
        "Function"
    };
    let Some(name) = ast::get_name_of_declaration(node) else {
        return prefix.into();
    };
    let name_text = if name.kind() == Kind::Identifier {
        name.text()
    } else {
        let range = trim_node_range(source_file, name);
        source_file.text()[range.pos as usize..range.end as usize].trim()
    };
    if name_text.is_empty() { prefix.into() } else { format!("{prefix} '{name_text}'") }
}

/// Reports whether the core consistent-return rule skips the implicit return check for `node`: class
/// constructors and functions whose name starts with an uppercase letter.
fn is_constructor<'db>(node: P<'db, Node<'db>>) -> bool {
    if node.kind() == Kind::Constructor {
        return true;
    }
    if !matches!(node.kind(), Kind::FunctionDeclaration | Kind::FunctionExpression) {
        return false;
    }
    let Some(name) = node.name() else {
        return false;
    };
    name.text().chars().next().is_some_and(|first| first.to_lowercase().next() != Some(first))
}

fn token_range<'db>(source_file: P<'db, SourceFile<'db>>, pos: u32) -> Range {
    let range = tsrs_scanner::get_range_of_token_at_position(source_file, pos);
    Range { pos: range.source_pos().unwrap(), end: range.source_end().unwrap() }
}

/// Returns where the core consistent-return rule reports a missing return at the end of `node`: the
/// `=>` of an arrow function, the key of a method, or else the function's name or first token.
fn get_implicit_return_range<'db>(
    source_file: P<'db, SourceFile<'db>>,
    node: P<'db, Node<'db>>,
) -> Range {
    match node.kind() {
        Kind::ArrowFunction => {
            return trim_node_range(
                source_file,
                node.as_arrow_function().equals_greater_than_token.unwrap(),
            );
        }
        Kind::MethodDeclaration | Kind::GetAccessor | Kind::SetAccessor => {
            if node.kind() == Kind::MethodDeclaration
                || node.parent().is_some_and(ast::is_class_like)
            {
                let mut name = node.name().unwrap();
                if name.kind() == Kind::ComputedPropertyName {
                    name = ast::skip_parentheses(name.expression().unwrap());
                }
                return trim_node_range(source_file, name);
            }
            let parameters = node.parameter_list().unwrap();
            return token_range(
                source_file,
                parameters.pos().expect_source("parsed parameter list") - 1,
            );
        }
        _ => {}
    }
    if let Some(name) = node.name() {
        return trim_node_range(source_file, name);
    }
    let mut pos = node.pos().expect_source("parsed function");
    if let Some(modifiers) = node.modifiers() {
        if let Some(&modifier) =
            modifiers.list.nodes().iter().find(|modifier| modifier.kind() == Kind::AsyncKeyword)
        {
            return trim_node_range(source_file, modifier);
        }
        pos = modifiers.end().expect_source("parsed modifiers");
    }
    token_range(source_file, pos)
}

fn is_promise_void<'db, 'cx>(
    checker: &mut Checker<'db, 'cx>,
    node: P<'db, Node<'db>>,
    t: P<'cx, Type<'db, 'cx>>,
    visited: &mut FxHashSet<P<'cx, Type<'db, 'cx>>>,
) -> bool {
    if !visited.insert(t) {
        return false;
    }
    if !t.flags().intersects(TypeFlags::Object)
        || !t.object_flags().intersects(ObjectFlags::Reference)
        || !is_thenable_type(checker, node, t)
    {
        return false;
    }
    let Some(&awaited) = checker.get_type_arguments(t).first() else {
        return false;
    };
    if union_type_parts(&awaited).iter().any(|part| part.flags().intersects(TypeFlags::Void)) {
        return true;
    }
    is_promise_void(checker, node, awaited, visited)
}

fn is_return_void_or_thenable_void<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
) -> bool {
    let t = context.checker.get_type_at_location(node);
    let signatures = context.checker.get_signatures_of_type(t, SignatureKind::Call);
    let is_async = ast::get_function_flags(Some(node)).intersects(FunctionFlags::Async);
    signatures.iter().any(|&signature| {
        let return_type = context.checker.get_return_type_of_signature(signature);
        if is_async {
            is_promise_void(context.checker, node, return_type, &mut FxHashSet::default())
        } else {
            union_type_parts(&return_type)
                .iter()
                .any(|part| part.flags().intersects(TypeFlags::Void))
        }
    })
}

fn get_has_return_value<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    treat_undefined_as_unspecified: bool,
) -> bool {
    let Some(expression) = node.as_return_statement().expression() else {
        return false;
    };
    if !treat_undefined_as_unspecified {
        return true;
    }
    let t = context.checker.get_type_at_location(expression);
    if t.flags() == TypeFlags::Undefined {
        return false;
    }
    let expression = ast::skip_parentheses(expression);
    !(expression.kind() == Kind::VoidExpression
        || expression.kind() == Kind::Identifier && expression.text() == "undefined")
}

fn report_mismatched_return_statement<'db>(
    context: &mut ScopedRuleContext<'db, '_, '_>,
    node: P<'db, Node<'db>>,
    state: &FunctionState<'db>,
) {
    if let Some(id) = state.message_id {
        context.report_node(node, id.message(&state.function_name_with_kind));
    }
}

pub struct ConsistentReturn<'db> {
    treat_undefined_as_unspecified: bool,
    current_function: Option<Box<FunctionState<'db>>>,
}

impl<'db> ConsistentReturn<'db> {
    pub fn new(options: &Value) -> Result<Self, String> {
        let treat_undefined_as_unspecified = match options {
            Value::Null => false,
            Value::Object(object) => match object.get("treatUndefinedAsUnspecified") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(value)) => *value,
                _ => {
                    return Err(
                        "consistent-return: treatUndefinedAsUnspecified must be a boolean".into()
                    );
                }
            },
            _ => return Err("consistent-return: options must be an object".into()),
        };
        Ok(Self { treat_undefined_as_unspecified, current_function: None })
    }

    fn enter_function<'cx>(
        &mut self,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        self.current_function = Some(Box::new(FunctionState {
            node,
            upper: self.current_function.take(),
            has_return: false,
            has_return_value: false,
            allows_void_return: is_return_void_or_thenable_void(context, node),
            function_name_with_kind: get_function_name_with_kind(context.source_file, node),
            message_id: None,
        }));
    }

    fn exit_function(&mut self, context: &mut ScopedRuleContext<'db, '_, '_>) {
        if let Some(state) = self.current_function.take() {
            if state.has_return_value
                && state.node.flags().intersects(NodeFlags::HasImplicitReturn)
                && !is_constructor(state.node)
            {
                let mut name = state.function_name_with_kind;
                name[..1].make_ascii_lowercase();
                context.report_range(
                    get_implicit_return_range(context.source_file, state.node),
                    MessageId::MissingReturn.message(&name),
                );
            }
            self.current_function = state.upper;
        }
    }

    fn on_return_statement<'cx>(
        &mut self,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        let Some(current) = &mut self.current_function else {
            return;
        };
        if node.as_return_statement().expression().is_none() && current.allows_void_return {
            return;
        }
        let has_return_value =
            get_has_return_value(context, node, self.treat_undefined_as_unspecified);
        if !current.has_return {
            current.has_return = true;
            current.has_return_value = has_return_value;
            current.message_id = Some(if has_return_value {
                MessageId::MissingReturnValue
            } else {
                MessageId::UnexpectedReturnValue
            });
            return;
        }
        if current.has_return_value != has_return_value {
            report_mismatched_return_statement(context, node, current);
        }
    }
}

impl<'db, 'cx> Rule<'db, tsrs_checker::Checker<'db, 'cx>> for ConsistentReturn<'db> {
    fn listens_to(&self, listener: Listener) -> bool {
        matches!(
            listener,
            Listener::Enter(
                Kind::FunctionDeclaration
                    | Kind::FunctionExpression
                    | Kind::ArrowFunction
                    | Kind::MethodDeclaration
                    | Kind::Constructor
                    | Kind::GetAccessor
                    | Kind::SetAccessor
                    | Kind::ReturnStatement
            ) | Listener::Exit(
                Kind::FunctionDeclaration
                    | Kind::FunctionExpression
                    | Kind::ArrowFunction
                    | Kind::MethodDeclaration
                    | Kind::Constructor
                    | Kind::GetAccessor
                    | Kind::SetAccessor
            )
        )
    }

    fn visit(
        &mut self,
        listener: Listener,
        node: P<'db, Node<'db>>,
        context: &mut ScopedRuleContext<'db, 'cx, '_>,
    ) {
        match listener {
            Listener::Enter(Kind::ReturnStatement) => self.on_return_statement(node, context),
            Listener::Enter(_) => self.enter_function(node, context),
            Listener::Exit(_) => self.exit_function(context),
            _ => {}
        }
    }
}
