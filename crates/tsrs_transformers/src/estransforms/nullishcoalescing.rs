use super::*;

// nullishcoalescing.go:8
struct NullishCoalescingTransformer<'db, 'cx> {
    base: ScopedTransformer<'db, 'cx>,
}

impl<'db: 'cx, 'cx> NullishCoalescingTransformer<'db, 'cx> {
    fn emit_context(&self) -> Rc<EmitContext<'db>> {
        self.base.emit_context()
    }

    fn factory(&self) -> &printer::NodeFactory<'db> {
        self.base.factory()
    }

    fn visitor(&self) -> ScopedNodeVisitor<'db, 'cx> {
        self.base.visitor()
    }

    // nullishcoalescing.go:12
    fn visit(&self, node: P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> {
        if !node.subtree_facts().intersects(SubtreeFacts::ContainsNullishCoalescing) {
            return Some(node);
        }
        match node.kind() {
            Kind::BinaryExpression => Some(self.visit_binary_expression(node)),
            _ => self.visitor().visit_each_child(Some(node)),
        }
    }

    // nullishcoalescing.go:24
    fn visit_binary_expression(&self, node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        let b = node.as_binary_expression();
        match b.operator_token.kind() {
            Kind::QuestionQuestionToken => {
                let f = self.factory();
                let mut left = self.visitor().visit_node(Some(b.left)).unwrap();
                let mut right = left;
                if !is_simple_copiable_expression(left) {
                    right = f.new_temp_variable();
                    self.emit_context().add_variable_declaration(right);
                    left = f.new_assignment_expression(right, left);
                }
                f.new_conditional_expression(
                    create_not_null_condition(&self.emit_context(), left, right, false),
                    f.new_token(Kind::QuestionToken),
                    right,
                    f.new_token(Kind::ColonToken),
                    self.visitor().visit_node(Some(b.right.get())).unwrap(),
                )
            }
            _ => self.visitor().visit_each_child(Some(node)).unwrap(),
        }
    }
}

// nullishcoalescing.go:46
#[expect(
    clippy::unnecessary_wraps,
    reason = "Transformer factories share an optional result so disabled transforms can return None."
)]
pub fn new_nullish_coalescing_transformer<'db, 'cx>(
    opt: &ScopedTransformOptions<'db, 'cx>,
) -> Option<ScopedTransformerHandle<'db, 'cx>> {
    let tx = Rc::new(NullishCoalescingTransformer { base: ScopedTransformer::default() });
    Some(tx.base.new_transformer(&tx, NullishCoalescingTransformer::visit, Rc::clone(&opt.context)))
}
