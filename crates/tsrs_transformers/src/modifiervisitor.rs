// Port of modifiervisitor.go.

use crate::*;

// modifiervisitor.go:8
struct ModifierVisitor {
    allowed_modifiers: ModifierFlags,
}

impl ModifierVisitor {
    // modifiervisitor.go:13
    fn visit<'db>(&self, node: P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> {
        let flags = ast::modifier_to_flag(node.kind());
        if flags != ModifierFlags::None && !flags.intersects(self.allowed_modifiers) {
            return None;
        }
        Some(node)
    }
}

// modifiervisitor.go:21
#[expect(
    clippy::redundant_pub_crate,
    reason = "Only the public API is re-exported; implementation helpers remain crate-private."
)]
pub(crate) fn extract_modifiers<'db>(
    emit_context: &EmitContext<'db>,
    modifiers: Option<P<'db, ModifierList<'db>>>,
    allowed: ModifierFlags,
) -> Option<P<'db, ModifierList<'db>>> {
    let modifiers = modifiers?;
    let filter = ModifierVisitor { allowed_modifiers: allowed };
    emit_context
        .new_node_visitor(Rc::new(move |_, n| filter.visit(n)))
        .visit_modifiers(Some(modifiers))
}
