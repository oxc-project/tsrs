// Port of transformer.go: the base embedded by every transformer.

use crate::*;

pub type TransformerHandle<'db> = ScopedTransformerHandle<'db, 'db>;

/// An entry visitor owns its concrete transform. The recursive visitors
/// stored inside that transform hold weak callbacks, so dropping the entry
/// releases the transform and its auxiliary visitors together.
pub struct ScopedTransformerHandle<'db, 'v> {
    entry: ast::ScopedNodeVisitor<'db, 'v>,
}

impl<'db: 'v, 'v> ScopedTransformerHandle<'db, 'v> {
    pub fn transform_source_file(&self, file: P<'db, SourceFile<'db>>) -> P<'db, SourceFile<'db>> {
        self.entry.clone().visit_source_file(file.as_node()).as_source_file_p()
    }
}

pub type Transformer<'db> = ScopedTransformer<'db, 'db>;

pub fn weak_visit<'db: 'v, 'v, T: 'v>(
    owner: &Rc<T>,
    visit: fn(&T, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>>,
) -> ast::ScopedVisitFn<'db, 'v> {
    let owner = Rc::downgrade(owner);
    Rc::new(move |_, node| visit(&owner.upgrade().expect("visitor outlived transformer"), node))
}

#[derive(Default)]
pub struct ScopedTransformer<'db, 'v> {
    emit_context: OnceCell<Rc<EmitContext<'db>>>,
    visitor: OnceCell<ast::ScopedNodeVisitor<'db, 'v>>,
}

impl<'db: 'v, 'v> ScopedTransformer<'db, 'v> {
    pub fn init(&self, visit: ast::ScopedVisitFn<'db, 'v>, emit_context: Rc<EmitContext<'db>>) {
        assert!(self.emit_context.get().is_none(), "Transformer already initialized");
        let _ = self.visitor.set(emit_context.new_node_visitor(visit));
        let _ = self.emit_context.set(emit_context);
    }

    pub fn emit_context(&self) -> Rc<EmitContext<'db>> {
        Rc::clone(self.emit_context.get().unwrap())
    }

    pub fn visitor(&self) -> ast::ScopedNodeVisitor<'db, 'v> {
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

impl<'db: 'v, 'v> ScopedTransformer<'db, 'v> {
    pub fn new_transformer<T: 'v>(
        &self,
        owner: &Rc<T>,
        visit: fn(&T, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>>,
        emit_context: Rc<EmitContext<'db>>,
    ) -> ScopedTransformerHandle<'db, 'v> {
        self.init(weak_visit(owner, visit), emit_context);
        let owner = Rc::clone(owner);
        ScopedTransformerHandle {
            entry: self
                .emit_context
                .get()
                .unwrap()
                .new_node_visitor(Rc::new(move |_, n| visit(&owner, n))),
        }
    }
}
