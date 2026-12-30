use crate::*;

// Non-function declarations in supplementalreferences.go (hand-ported in types.rs):
//   type SupplementalReferencesTransformer (supplementalreferences.go:12)

// supplementalreferences.go:19
pub fn new_supplemental_references_transformer<'db: 'cx, 'cx>(
    host: Rc<dyn DeclarationEmitHost<'db> + 'cx>,
    source_file: P<'db, SourceFile<'db>>,
    declaration_file_path: &str,
    force_declaration_paths: bool,
) -> ScopedSupplementalReferencesTransformer<'db, 'cx> {
    ScopedSupplementalReferencesTransformer {
        host,
        supplemental_files: source_file.supplemental_source_files().to_vec(),
        declaration_file_path: declaration_file_path.to_string(),
        force_declaration_paths,
    }
}

impl<'db: 'cx, 'cx> ScopedSupplementalReferencesTransformer<'db, 'cx> {
    // supplementalreferences.go:28
    pub fn transform_source_file(
        &self,
        source_file: P<'db, SourceFile<'db>>,
    ) -> P<'db, SourceFile<'db>> {
        for &supplemental in &self.supplemental_files {
            if !self.host.source_file_may_be_emitted(supplemental, self.force_declaration_paths) {
                continue;
            }
            let output_paths =
                self.host.get_output_paths_for(supplemental, self.force_declaration_paths);
            let declaration_path = output_paths.declaration_file_path();
            if declaration_path.is_empty() {
                continue;
            }
            let mut referenced_files = source_file.referenced_files().to_vec();
            referenced_files.push(P::new_owned(
                source_file.db,
                FileReference {
                    text_range: tsrs_core::TextRange::synthetic(),
                    file_name: tspath::get_relative_path_from_file(
                        &self.declaration_file_path,
                        declaration_path,
                        &tspath::ComparePathsOptions {
                            current_directory: self.host.get_current_directory().to_string(),
                            use_case_sensitive_file_names: self
                                .host
                                .use_case_sensitive_file_names(),
                        },
                    ),
                    resolution_mode: tsrs_core::ResolutionMode::default(),
                    preserve: false,
                },
            ));
            source_file.set_referenced_files(referenced_files);
        }
        source_file
    }

    // supplementalreferences.go:52
    #[expect(
        clippy::unused_self,
        reason = "Declaration transformers expose diagnostics through the same instance interface."
    )]
    pub fn get_diagnostics(&self) -> Vec<P<'db, Diagnostic<'db>>> {
        Vec::new()
    }
}
