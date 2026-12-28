use super::*;

// impliedmodule.go:10
struct ImpliedModuleTransformer<'db> {
    base: Transformer<'db>,
    opts: TransformOptions<'db>,
    get_emit_module_format_of_file: Rc<dyn Fn(P<'db, SourceFile<'db>>) -> ModuleKind + 'db>,
    cjs_transformer: OnceCell<TransformerHandle<'db>>,
    esm_transformer: OnceCell<TransformerHandle<'db>>,
}

// impliedmodule.go:19
#[expect(
    clippy::unnecessary_wraps,
    reason = "Transformer factories share an optional result so disabled transforms can return None."
)]
pub fn new_implied_module_transformer<'db>(
    opts: &TransformOptions<'db>,
) -> Option<TransformerHandle<'db>> {
    let tx = Rc::new(ImpliedModuleTransformer {
        base: Transformer::default(),
        opts: opts.clone(),
        get_emit_module_format_of_file: Rc::clone(&opts.get_emit_module_format_of_file),
        cjs_transformer: OnceCell::new(),
        esm_transformer: OnceCell::new(),
    });
    Some(tx.base.new_transformer(&tx, |tx, n| Some(tx.visit(n)), Rc::clone(&opts.context)))
}

impl<'db> ImpliedModuleTransformer<'db> {
    // impliedmodule.go:24
    fn visit(&self, mut node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        if node.kind() == Kind::SourceFile {
            node = self.visit_source_file(node.as_source_file_p());
        }
        node
    }

    // impliedmodule.go:32
    fn visit_source_file(&self, node: P<'db, SourceFile<'db>>) -> P<'db, Node<'db>> {
        if node.is_declaration_file.get() {
            return node.as_node();
        }

        let format = (self.get_emit_module_format_of_file)(node);

        let transformer = if format >= ModuleKind::ES2015 {
            self.esm_transformer.get_or_init(|| new_es_module_transformer(&self.opts).unwrap())
        } else {
            self.cjs_transformer
                .get_or_init(|| new_common_js_module_transformer(&self.opts).unwrap())
        };

        transformer.transform_source_file(node).as_node()
    }
}
