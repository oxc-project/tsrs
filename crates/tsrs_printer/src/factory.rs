use std::ops::Deref;
use std::rc::{Rc, Weak};

use tsrs_ast as ast;
use tsrs_ast::*;
use tsrs_core::*;

use crate::*;

// Go embeds `ast.NodeFactory`; here it is the `node_factory` field, reachable through Deref so that
// `factory.new_identifier(..)` works like the promoted Go methods. Like `ast::NodeFactory` it is a handle: all methods
// take `&self` and `clone()` shares the factory, so nested calls (`f.new_x(f.new_y())`) port as written. This file
// holds the parts the printer, the checker's node builder and the EmitContext environment/visitor hooks use
// (generated names, string literals from nodes, assignment/strict-equality/void-zero/type-check expressions); the
// emit-only transform helpers of factory.go are in factory_2.rs.
#[derive(Clone)]
pub struct NodeFactory<'db> {
    node_factory: ast::NodeFactory<'db>,
    // The context owns this factory and the hooks. Backreferences cannot retain it.
    emit_context: Weak<EmitContext<'db>>,
}

impl<'db> Deref for NodeFactory<'db> {
    type Target = ast::NodeFactory<'db>;
    fn deref(&self) -> &ast::NodeFactory<'db> {
        &self.node_factory
    }
}

/// Build hooks for the context under construction. They run only once it is published.
pub(crate) fn new_node_factory_for_context<'db>(
    db: tsrs_ast::Db<'db>,
    owner: &Weak<EmitContext<'db>>,
) -> NodeFactory<'db> {
    let update = Weak::clone(owner);
    let clone = Weak::clone(owner);
    NodeFactory {
        node_factory: ast::new_node_factory(
            db,
            NodeFactoryHooks {
                on_create: Some(Rc::new(EmitContext::on_create)),
                on_update: Some(Rc::new(move |updated, original| {
                    update.upgrade().expect("emit context released").on_update(updated, original);
                })),
                on_clone: Some(Rc::new(move |updated, original| {
                    clone.upgrade().expect("emit context released").on_clone(updated, original);
                })),
            },
        ),
        emit_context: Weak::clone(owner),
    }
}

impl<'db> NodeFactory<'db> {
    pub fn fresh(db: tsrs_ast::Db<'db>) -> Self {
        Self { node_factory: ast::NodeFactory::fresh(db), emit_context: Weak::new() }
    }
    pub fn as_node_factory(&self) -> &ast::NodeFactory<'db> {
        &self.node_factory
    }

    pub(crate) fn emit_context(&self) -> Rc<EmitContext<'db>> {
        self.emit_context.upgrade().expect("emit context released")
    }

    fn new_generated_identifier(
        &self,
        kind: GeneratedIdentifierFlags,
        text: &str,
        node: Option<P<'db, Node<'db>>>,
        options: AutoGenerateOptions<'db>,
    ) -> P<'db, Node<'db>> {
        let id = next_auto_generate_id();

        let mut text = text.to_string();
        if text.is_empty() {
            text = match node {
                None => format!("(auto@{})", id.0),
                Some(node) if is_member_name(node) => node.text().to_string(),
                Some(node) => format!(
                    "(generated@{})",
                    get_node_id(self.emit_context().get_node_for_generated_name_worker(node, id)).0
                ),
            };
            text = format_generated_name(
                false, /*privateName*/
                options.prefix,
                &text,
                options.suffix,
            );
        }

        let name = self.new_identifier(alloc_str(self.db, &text));
        let auto_generate = AutoGenerateInfo {
            id,
            flags: kind | (options.flags & !GeneratedIdentifierFlags::KindMask),
            prefix: options.prefix,
            suffix: options.suffix,
            node,
        };
        self.emit_context().set_auto_generate_info(name, auto_generate);
        name
    }

    // Allocates a new temp variable name, but does not record it in the environment. It is recommended to pass this to either
    // `AddVariableDeclaration` or `AddLexicalDeclaration` to ensure it is properly tracked, if you are not otherwise handling
    // it yourself.
    pub fn new_temp_variable(&self) -> P<'db, Node<'db>> {
        self.new_temp_variable_ex(AutoGenerateOptions::default())
    }

    // Allocates a new temp variable name, but does not record it in the environment. It is recommended to pass this to either
    // `AddVariableDeclaration` or `AddLexicalDeclaration` to ensure it is properly tracked, if you are not otherwise handling
    // it yourself.
    pub fn new_temp_variable_ex(&self, options: AutoGenerateOptions<'db>) -> P<'db, Node<'db>> {
        self.new_generated_identifier(
            GeneratedIdentifierFlags::Auto,
            "",
            None, /*node*/
            options,
        )
    }

    // Allocates a new loop variable name.

    // Allocates a new loop variable name.

    // Allocates a new unique name based on the provided text.
    pub fn new_unique_name(&self, text: &str) -> P<'db, Node<'db>> {
        self.new_unique_name_ex(text, AutoGenerateOptions::default())
    }

    // Allocates a new unique name based on the provided text.
    pub fn new_unique_name_ex(
        &self,
        text: &str,
        options: AutoGenerateOptions<'db>,
    ) -> P<'db, Node<'db>> {
        self.new_generated_identifier(
            GeneratedIdentifierFlags::Unique,
            text,
            None, /*node*/
            options,
        )
    }

    // Allocates a new unique name based on the provided node.
    pub fn new_generated_name_for_node(&self, node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        self.new_generated_name_for_node_ex(node, AutoGenerateOptions::default())
    }

    // Allocates a new unique name based on the provided node.
    pub fn new_generated_name_for_node_ex(
        &self,
        node: P<'db, Node<'db>>,
        options: AutoGenerateOptions<'db>,
    ) -> P<'db, Node<'db>> {
        let mut options = options;
        if !options.prefix.is_empty() || !options.suffix.is_empty() {
            options.flags |= GeneratedIdentifierFlags::Optimistic;
        }

        self.new_generated_identifier(GeneratedIdentifierFlags::Node, "", Some(node), options)
    }

    fn new_generated_private_identifier(
        &self,
        kind: GeneratedIdentifierFlags,
        text: &str,
        node: Option<P<'db, Node<'db>>>,
        options: AutoGenerateOptions<'db>,
    ) -> P<'db, Node<'db>> {
        let id = next_auto_generate_id();

        let mut text = text.to_string();
        if text.is_empty() {
            text = match node {
                None => format!("(auto@{})", id.0),
                Some(node) if is_member_name(node) => node.text().to_string(),
                Some(node) => format!(
                    "(generated@{})",
                    get_node_id(self.emit_context().get_node_for_generated_name_worker(node, id)).0
                ),
            };
            text = format_generated_name(
                true, /*privateName*/
                options.prefix,
                &text,
                options.suffix,
            );
        } else if !text.starts_with('#') {
            panic!("First character of private identifier must be #: {text}");
        }

        let name = self.new_private_identifier(alloc_str(self.db, &text));
        let auto_generate = AutoGenerateInfo {
            id,
            flags: kind | (options.flags & !GeneratedIdentifierFlags::KindMask),
            prefix: options.prefix,
            suffix: options.suffix,
            node,
        };
        self.emit_context().set_auto_generate_info(name, auto_generate);
        name
    }

    // Allocates a new unique private name based on the provided text.

    // Allocates a new unique private name based on the provided text.

    // Allocates a new unique private name based on the provided node.

    // Allocates a new unique private name based on the provided node.
    pub fn new_generated_private_name_for_node_ex(
        &self,
        node: P<'db, Node<'db>>,
        options: AutoGenerateOptions<'db>,
    ) -> P<'db, Node<'db>> {
        let mut options = options;
        if !options.prefix.is_empty() || !options.suffix.is_empty() {
            options.flags |= GeneratedIdentifierFlags::Optimistic;
        }

        self.new_generated_private_identifier(
            GeneratedIdentifierFlags::Node,
            "",
            Some(node),
            options,
        )
    }

    // Allocates a new StringLiteral whose source text is derived from the provided node. This is often used to create a
    // string representation of an Identifier or NumericLiteral.
    pub fn new_string_literal_from_node(
        &self,
        text_source_node: P<'db, Node<'db>>,
    ) -> P<'db, Node<'db>> {
        let text = match text_source_node.kind() {
            Kind::Identifier
            | Kind::PrivateIdentifier
            | Kind::JsxNamespacedName
            | Kind::StringLiteral
            | Kind::NumericLiteral
            | Kind::BigIntLiteral
            | Kind::NoSubstitutionTemplateLiteral
            | Kind::TemplateHead
            | Kind::TemplateMiddle
            | Kind::TemplateTail
            | Kind::RegularExpressionLiteral => text_source_node.text(),
            _ => "",
        };
        let node = self.new_string_literal(text, TokenFlags::None);
        self.emit_context().set_text_source(node, text_source_node);
        node
    }

    //
    // Common Operators
    //

    // factory.go:213
    pub fn new_assignment_expression(
        &self,
        left: P<'db, Node<'db>>,
        right: P<'db, Node<'db>>,
    ) -> P<'db, Node<'db>> {
        self.new_binary_expression(
            None, /*modifiers*/
            left,
            None, /*typeNode*/
            self.new_token(Kind::EqualsToken),
            right,
        )
    }

    // factory.go:229
    pub(crate) fn new_strict_equality_expression(
        &self,
        left: P<'db, Node<'db>>,
        right: P<'db, Node<'db>>,
    ) -> P<'db, Node<'db>> {
        self.new_binary_expression(
            None, /*modifiers*/
            left,
            None, /*typeNode*/
            self.new_token(Kind::EqualsEqualsEqualsToken),
            right,
        )
    }

    //
    // Compound Nodes
    //

    // factory.go:241
    pub fn new_void_zero_expression(&self) -> P<'db, Node<'db>> {
        self.new_void_expression(self.new_numeric_literal("0", TokenFlags::None))
    }

    // factory.go:345
    pub fn new_type_check(&self, value: P<'db, Node<'db>>, tag: &str) -> P<'db, Node<'db>> {
        if tag == "null" {
            self.new_strict_equality_expression(
                value,
                self.new_keyword_expression(Kind::NullKeyword),
            )
        } else if tag == "undefined" {
            self.new_strict_equality_expression(value, self.new_void_zero_expression())
        } else {
            self.new_strict_equality_expression(
                self.new_type_of_expression(value),
                self.new_string_literal(alloc_str(self.db, tag), TokenFlags::None),
            )
        }
    }
}
