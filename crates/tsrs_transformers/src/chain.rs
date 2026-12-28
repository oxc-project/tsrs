// Port of chain.go.

use crate::*;

// chain.go:10
struct ChainedTransformer {
    base: Transformer,
    components: Vec<TransformerHandle>,
}

impl ChainedTransformer {
    // chain.go:15
    fn visit(&self, node: P<Node>) -> P<Node> {
        assert!(
            node.kind() == Kind::SourceFile,
            "Chained transform passed non-sourcefile initial node"
        );
        let mut result = node.as_source_file_p();
        result = self.components.iter().fold(result, |mut result, t| {
            result = t.transform_source_file(result);

            result
        });
        result.as_node()
    }
}

// chain.go:26
#[derive(Clone)]
pub struct TransformOptions {
    pub context: Rc<EmitContext>,
    pub compiler_options: P<CompilerOptions>,
    pub resolver: ReferenceResolverRef,
    pub emit_resolver: Option<Resolver>,
    pub get_emit_module_format_of_file: Rc<dyn Fn(P<SourceFile>) -> ModuleKind>,
    pub content_mapper_extension_rewrites: Vec<tspath::ExtensionRewrite>,
    pub content_mapper_extension_for_file_name: Option<Rc<dyn Fn(&str) -> String>>,
    pub use_case_sensitive_file_names: bool,
}

// chain.go:34
pub type TransformerFactory = fn(opt: &TransformOptions) -> Option<TransformerHandle>;

// Chains transforms in left-to-right order, running them one at a time in order (as opposed to interleaved at each node)
// - the resulting combined transform only operates on SourceFile nodes
// chain.go:38. Go returns a closure; callers invoke the result immediately (`chain(&[a, b])(opt)`).
pub(crate) fn chain(
    transforms: &[TransformerFactory],
) -> Box<dyn Fn(&TransformOptions) -> Option<TransformerHandle>> {
    if transforms.len() < 2 {
        assert!(
            !transforms.is_empty(),
            "Expected some number of transforms to chain, but got none"
        );
        return Box::new(transforms[0]);
    }
    let transforms = transforms.to_vec();
    Box::new(move |opt: &TransformOptions| {
        let mut constructed: Vec<TransformerHandle> = Vec::with_capacity(transforms.len());
        constructed.extend(transforms.iter().filter_map(|t| {
            // TODO: flatten nested chains?
            t(opt)
        }));
        match constructed.len() {
            0 => return None,
            1 => return constructed.pop(),
            _ => {}
        }
        let ch =
            Rc::new(ChainedTransformer { base: Transformer::default(), components: constructed });
        Some(ch.base.new_transformer(&ch, |ch, n| Some(ch.visit(n)), Rc::clone(&opt.context)))
    })
}
