// Port of transformer.go: the base embedded by every transformer.

use crate::*;

/// An entry visitor owns its concrete transform. The recursive visitors
/// stored inside that transform hold weak callbacks, so dropping the entry
/// releases the transform and its auxiliary visitors together.
pub struct TransformerHandle<'db> {
    entry: ast::NodeVisitor<'db>,
}

impl<'db> TransformerHandle<'db> {
    pub fn transform_source_file(&self, file: P<'db, SourceFile<'db>>) -> P<'db, SourceFile<'db>> {
        self.entry.clone().visit_source_file(file.as_node()).as_source_file_p()
    }
}

pub fn weak_visit<'db, T: 'db>(
    owner: &Rc<T>,
    visit: fn(&T, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>>,
) -> ast::VisitFn<'db> {
    let owner = Rc::downgrade(owner);
    Rc::new(move |_, node| visit(&owner.upgrade().expect("visitor outlived transformer"), node))
}

#[derive(Default)]
pub struct Transformer<'db> {
    emit_context: OnceCell<Rc<EmitContext<'db>>>,
    visitor: OnceCell<ast::NodeVisitor<'db>>,
}

impl<'db> Transformer<'db> {
    pub fn init(&self, visit: ast::VisitFn<'db>, emit_context: Rc<EmitContext<'db>>) {
        assert!(self.emit_context.get().is_none(), "Transformer already initialized");
        let _ = self.visitor.set(emit_context.new_node_visitor(visit));
        let _ = self.emit_context.set(emit_context);
    }

    pub fn new_transformer<T: 'db>(
        &self,
        owner: &Rc<T>,
        visit: fn(&T, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>>,
        emit_context: Rc<EmitContext<'db>>,
    ) -> TransformerHandle<'db> {
        self.init(weak_visit(owner, visit), emit_context);
        let owner = Rc::clone(owner);
        TransformerHandle {
            entry: self
                .emit_context
                .get()
                .unwrap()
                .new_node_visitor(Rc::new(move |_, n| visit(&owner, n))),
        }
    }

    pub fn emit_context(&self) -> Rc<EmitContext<'db>> {
        Rc::clone(self.emit_context.get().unwrap())
    }

    pub fn visitor(&self) -> ast::NodeVisitor<'db> {
        self.visitor.get().unwrap().clone()
    }

    pub fn factory(&self) -> &printer::NodeFactory<'db> {
        &self.emit_context.get().unwrap().factory
    }

    pub fn transform_source_file(&self, file: P<'db, SourceFile<'db>>) -> P<'db, SourceFile<'db>> {
        let visited = self.visitor().visit_source_file(file.as_node());
        visited.as_source_file_p()
    }
}
