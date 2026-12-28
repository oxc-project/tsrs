use crate::*;

// optionalcatch.go:8
struct OptionalCatchTransformer<'db> {
    base: Transformer<'db>,
}

impl<'db> OptionalCatchTransformer<'db> {
    fn factory(&self) -> &printer::NodeFactory<'db> {
        self.base.factory()
    }

    fn visitor(&self) -> NodeVisitor<'db> {
        self.base.visitor()
    }

    // optionalcatch.go:12
    fn visit(&self, node: P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> {
        if !node.subtree_facts().intersects(SubtreeFacts::ContainsMissingCatchClauseVariable) {
            return Some(node);
        }
        match node.kind() {
            Kind::CatchClause => Some(self.visit_catch_clause(node)),
            _ => self.visitor().visit_each_child(Some(node)),
        }
    }

    // optionalcatch.go:24
    fn visit_catch_clause(&self, node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        let c = node.as_catch_clause();
        if c.variable_declaration.is_none() {
            let f = self.factory();
            // Go: ch.Visitor().Visit(node.Block), the visitor's raw visit callback.
            return f.new_catch_clause(
                Some(f.new_variable_declaration(f.new_temp_variable(), None, None, None)),
                self.visit(c.block).unwrap(),
            );
        }
        self.visitor().visit_each_child(Some(node)).unwrap()
    }
}

// optionalcatch.go:34
#[expect(
    clippy::unnecessary_wraps,
    reason = "Transformer factories share an optional result so disabled transforms can return None."
)]
pub fn new_optional_catch_transformer<'db>(
    opt: &TransformOptions<'db>,
) -> Option<TransformerHandle<'db>> {
    let tx = Rc::new(OptionalCatchTransformer { base: Transformer::default() });
    Some(tx.base.new_transformer(&tx, OptionalCatchTransformer::visit, Rc::clone(&opt.context)))
}
