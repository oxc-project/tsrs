// Port of modifiervisitor.go.

use crate::*;

// modifiervisitor.go:8
struct ModifierVisitor {
    allowed_modifiers: ModifierFlags,
}

impl ModifierVisitor {
    // modifiervisitor.go:13
    fn visit(&self, node: P<Node>) -> Option<P<Node>> {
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
pub(crate) fn extract_modifiers(
    emit_context: &EmitContext,
    modifiers: Option<P<ModifierList>>,
    allowed: ModifierFlags,
) -> Option<P<ModifierList>> {
    let modifiers = modifiers?;
    let filter = ModifierVisitor { allowed_modifiers: allowed };
    emit_context
        .new_node_visitor(Rc::new(move |_, n| filter.visit(n)))
        .visit_modifiers(Some(modifiers))
}
