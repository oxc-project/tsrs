// Port of transformer.go: the base embedded by every transformer.

use crate::*;

/// An entry visitor owns its concrete transform. The recursive visitors
/// stored inside that transform hold weak callbacks, so dropping the entry
/// releases the transform and its auxiliary visitors together.
pub struct TransformerHandle {
    entry: ast::NodeVisitor,
}

impl TransformerHandle {
    pub fn transform_source_file(&self, file: P<SourceFile>) -> P<SourceFile> {
        self.entry.clone().visit_source_file(file.as_node()).as_source_file_p()
    }
}

pub fn weak_visit<T: 'static>(
    owner: &Rc<T>,
    visit: fn(&T, P<Node>) -> Option<P<Node>>,
) -> ast::VisitFn {
    let owner = Rc::downgrade(owner);
    Rc::new(move |_, node| visit(&owner.upgrade().expect("visitor outlived transformer"), node))
}

#[derive(Default)]
pub struct Transformer {
    emit_context: OnceCell<Rc<EmitContext>>,
    visitor: OnceCell<ast::NodeVisitor>,
}

impl Transformer {
    pub fn init(&self, visit: ast::VisitFn, emit_context: Rc<EmitContext>) {
        assert!(self.emit_context.get().is_none(), "Transformer already initialized");
        let _ = self.visitor.set(emit_context.new_node_visitor(visit));
        let _ = self.emit_context.set(emit_context);
    }

    pub fn new_transformer<T: 'static>(
        &self,
        owner: &Rc<T>,
        visit: fn(&T, P<Node>) -> Option<P<Node>>,
        emit_context: Rc<EmitContext>,
    ) -> TransformerHandle {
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

    pub fn emit_context(&self) -> Rc<EmitContext> {
        Rc::clone(self.emit_context.get().unwrap())
    }

    pub fn visitor(&self) -> ast::NodeVisitor {
        self.visitor.get().unwrap().clone()
    }

    pub fn factory(&self) -> &printer::NodeFactory {
        &self.emit_context.get().unwrap().factory
    }

    pub fn transform_source_file(&self, file: P<SourceFile>) -> P<SourceFile> {
        let visited = self.visitor().visit_source_file(file.as_node());
        visited.as_source_file_p()
    }
}
