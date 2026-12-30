use crate::*;

// exponentiation.go:8
struct ExponentiationTransformer<'db, 'cx> {
    base: ScopedTransformer<'db, 'cx>,
}

impl<'db: 'cx, 'cx> ExponentiationTransformer<'db, 'cx> {
    fn emit_context(&self) -> Rc<EmitContext<'db>> {
        self.base.emit_context()
    }

    fn factory(&self) -> &printer::NodeFactory<'db> {
        self.base.factory()
    }

    fn visitor(&self) -> ScopedNodeVisitor<'db, 'cx> {
        self.base.visitor()
    }

    // exponentiation.go:12
    fn visit(&self, node: P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> {
        if !node.subtree_facts().intersects(SubtreeFacts::ContainsExponentiationOperator) {
            return Some(node);
        }
        match node.kind() {
            Kind::BinaryExpression => Some(self.visit_binary_expression(node)),
            _ => self.visitor().visit_each_child(Some(node)),
        }
    }

    // exponentiation.go:24
    fn visit_binary_expression(&self, node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        match node.as_binary_expression().operator_token.kind() {
            Kind::AsteriskAsteriskEqualsToken => {
                return self.visit_exponentiation_assignment_expression(node);
            }
            Kind::AsteriskAsteriskToken => return self.visit_exponentiation_expression(node),
            _ => {}
        }
        self.visitor().visit_each_child(Some(node)).unwrap()
    }

    // exponentiation.go:34
    fn visit_exponentiation_assignment_expression(
        &self,
        node: P<'db, Node<'db>>,
    ) -> P<'db, Node<'db>> {
        let f = self.factory();
        let target: P<'db, Node<'db>>;
        let value: P<'db, Node<'db>>;
        let b = node.as_binary_expression();
        let left = ast::skip_outer_expressions(
            self.visitor().visit_node(Some(b.left)).unwrap(),
            OuterExpressionKinds::Parentheses | OuterExpressionKinds::PartiallyEmittedExpressions,
        );
        let right = self.visitor().visit_node(Some(b.right.get())).unwrap();
        let mut expression_temp: Option<P<'db, Node<'db>>> = None;
        let mut obj_expr: Option<P<'db, Node<'db>>> = None;
        if ast::is_access_expression(left) {
            expression_temp = left.expression();
            obj_expr = expression_temp;
            if expression_temp.unwrap().kind() != Kind::SuperKeyword {
                let temp = f.new_temp_variable();
                expression_temp = Some(temp);
                self.emit_context().add_variable_declaration(temp);
                let assignment = f.new_assignment_expression(temp, left.expression().unwrap());
                assignment.set_loc(self.factory().db, left.expression().unwrap().loc());
                obj_expr = Some(assignment);
            }
        }
        if ast::is_element_access_expression(left) {
            // Transforms `a[x] **= b` into `(_a = a)[_x = x] = Math.pow(_a[_x], b)`
            let argument_expression_temp = f.new_temp_variable();
            self.emit_context().add_variable_declaration(argument_expression_temp);

            let access_expr = f.new_assignment_expression(
                argument_expression_temp,
                left.as_element_access_expression().argument_expression,
            );
            access_expr.set_loc(
                self.factory().db,
                left.as_element_access_expression().argument_expression.loc(),
            );

            target = f.new_element_access_expression(
                obj_expr.unwrap(),
                None,
                access_expr,
                NodeFlags::None,
            );

            value = f.new_element_access_expression(
                expression_temp.unwrap(),
                None,
                argument_expression_temp,
                NodeFlags::None,
            );
            value.set_loc(self.factory().db, left.loc());
        } else if ast::is_property_access_expression(left) {
            // Transforms `a.x **= b` into `(_a = a).x = Math.pow(_a.x, b)`
            target = f.new_property_access_expression(
                obj_expr.unwrap(),
                None,
                left.name().unwrap(),
                NodeFlags::None,
            );
            target.set_loc(self.factory().db, left.loc());

            value = f.new_property_access_expression(
                expression_temp.unwrap(),
                None,
                left.name().unwrap(),
                NodeFlags::None,
            );
            value.set_loc(self.factory().db, left.loc());
        } else {
            // Transforms `a **= b` into `a = Math.pow(a, b)`
            target = left;
            value = left;
        }

        let rhs = f.new_global_method_call("Math", "pow", vec![value, right]);
        rhs.set_loc(self.factory().db, node.loc());
        let result = f.new_assignment_expression(target, rhs);
        result.set_loc(self.factory().db, node.loc());
        result
    }

    // exponentiation.go:79
    fn visit_exponentiation_expression(&self, node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        let b = node.as_binary_expression();
        let left = self.visitor().visit_node(Some(b.left)).unwrap();
        let right = self.visitor().visit_node(Some(b.right.get())).unwrap();
        let result = self.factory().new_global_method_call("Math", "pow", vec![left, right]);
        result.set_loc(self.factory().db, node.loc());
        result
    }
}

// exponentiation.go:87
#[expect(
    clippy::unnecessary_wraps,
    reason = "Transformer factories share an optional result so disabled transforms can return None."
)]
pub fn new_exponentiation_transformer<'db, 'cx>(
    opt: &ScopedTransformOptions<'db, 'cx>,
) -> Option<ScopedTransformerHandle<'db, 'cx>> {
    let tx = Rc::new(ExponentiationTransformer { base: ScopedTransformer::default() });
    Some(tx.base.new_transformer(&tx, ExponentiationTransformer::visit, Rc::clone(&opt.context)))
}
