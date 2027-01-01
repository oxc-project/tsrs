// `impl checker.Program for *compiler.Program` (the Go assertion `var _ checker.Program = (*Program)(nil)`).

use rustc_hash::FxHashMap;
use std::sync::Arc;
use tsrs_ast::{Diagnostic, Node, SourceFile, SourceFileMetaData};
use tsrs_core::tspath::Path;
use tsrs_core::{CompilerOptions, ModuleKind, P, ResolutionMode};
use tsrs_module::symlinks::KnownSymlinks;
use tsrs_module::{ModeAwareCache, ResolvedModule, packagejson};
use tsrs_tsoptions::{ParsedCommandLine, SourceOutputAndProjectReference};

use crate::program::Program;

impl<'db> tsrs_checker::Program<'db> for Program<'db> {
    fn shared_results(&self) -> Option<&tsrs_checker::SharedResults<'db>> {
        Some(&self.shared_results)
    }

    fn options(&self) -> P<'db, CompilerOptions> {
        Program::options(self)
    }

    fn source_files(&self) -> &[P<'db, SourceFile<'db>>] {
        Program::source_files(self)
    }

    fn js_emit_const_enum_names(&self) -> Option<&rustc_hash::FxHashSet<&'db str>> {
        self.js_emit_const_enum_names.get()
    }

    fn bind_source_files(&self) {
        Program::bind_source_files(self);
    }

    fn file_exists(&self, file_name: &str) -> bool {
        Program::file_exists(self, file_name)
    }

    fn get_source_file(&self, file_name: &str) -> Option<P<'db, SourceFile<'db>>> {
        Program::get_source_file(self, file_name)
    }

    fn get_source_file_for_resolved_module(
        &self,
        file_name: &str,
    ) -> Option<P<'db, SourceFile<'db>>> {
        Program::get_source_file_for_resolved_module(self, file_name)
    }

    fn get_emit_module_format_of_file(&self, source_file: P<'db, SourceFile<'db>>) -> ModuleKind {
        Program::get_emit_module_format_of_file(self, source_file)
    }

    fn get_emit_syntax_for_usage_location(
        &self,
        source_file: P<'db, SourceFile<'db>>,
        usage_location: P<'db, Node<'db>>,
    ) -> ResolutionMode {
        Program::get_emit_syntax_for_usage_location(self, source_file, usage_location)
    }

    fn get_implied_node_format_for_emit(&self, source_file: P<'db, SourceFile<'db>>) -> ModuleKind {
        Program::get_implied_node_format_for_emit(self, source_file)
    }

    fn get_resolved_module(
        &self,
        current_source_file: P<'db, SourceFile<'db>>,
        module_reference: &str,
        mode: ResolutionMode,
    ) -> Option<P<'db, ResolvedModule<'db>>> {
        Program::get_resolved_module(self, current_source_file, module_reference, mode)
    }

    fn get_resolved_modules(
        &self,
    ) -> &FxHashMap<Path, ModeAwareCache<'db, P<'db, ResolvedModule<'db>>>> {
        Program::get_resolved_modules(self)
    }

    fn get_packages_map(&self) -> &FxHashMap<String, bool> {
        Program::get_packages_map(self)
    }

    fn get_source_file_meta_data(&self, path: &Path) -> SourceFileMetaData {
        Program::get_source_file_meta_data(self, path).clone()
    }

    fn get_jsx_runtime_import_specifier(&self, path: &Path) -> (String, Option<P<'db, Node<'db>>>) {
        Program::get_jsx_runtime_import_specifier(self, path)
    }

    fn get_import_helpers_import_specifier(&self, path: &Path) -> Option<P<'db, Node<'db>>> {
        Program::get_import_helpers_import_specifier(self, path)
    }

    fn source_file_may_be_emitted(
        &self,
        source_file: P<'db, SourceFile<'db>>,
        force_dts_emit: bool,
    ) -> bool {
        Program::source_file_may_be_emitted(self, source_file, force_dts_emit)
    }

    fn is_bundled_library(&self, file: P<'db, SourceFile<'db>>) -> bool {
        tsrs_vfs::bundled::embedded_file(file.file_name()) == Some(file.text())
    }

    fn is_source_file_default_library(&self, path: &Path) -> bool {
        Program::is_source_file_default_library(self, path)
    }

    fn get_project_reference_from_output_dts(
        &self,
        path: &Path,
    ) -> Option<P<'db, SourceOutputAndProjectReference<'db>>> {
        Program::get_project_reference_from_output_dts(self, path)
    }

    fn get_project_reference_from_source(
        &self,
        path: &Path,
    ) -> Option<P<'db, SourceOutputAndProjectReference<'db>>> {
        Program::get_project_reference_from_source(self, path)
    }

    fn get_redirect_for_resolution(
        &self,
        file: P<'db, SourceFile<'db>>,
    ) -> Option<P<'db, ParsedCommandLine<'db>>> {
        Program::get_redirect_for_resolution(self, file)
    }

    fn common_source_directory(&self) -> String {
        Program::common_source_directory(self).to_string()
    }

    fn use_case_sensitive_file_names(&self) -> bool {
        Program::use_case_sensitive_file_names(self)
    }

    fn get_current_directory(&self) -> String {
        Program::get_current_directory(self).to_string()
    }

    fn get_default_resolution_mode_for_file(
        &self,
        file: P<'db, SourceFile<'db>>,
    ) -> ResolutionMode {
        Program::get_default_resolution_mode_for_file(self, file)
    }

    fn get_mode_for_usage_location(
        &self,
        file: P<'db, SourceFile<'db>>,
        module_specifier: P<'db, Node<'db>>,
    ) -> ResolutionMode {
        Program::get_mode_for_usage_location(self, file, module_specifier)
    }

    fn as_module_specifier_generation_host(
        &self,
    ) -> &dyn tsrs_modulespecifiers::ModuleSpecifierGenerationHost<'db> {
        self
    }

    fn tsgo_default_check_slot(&self, file: P<'db, SourceFile<'db>>) -> Option<(u32, u32)> {
        let owner = self.owner()?;
        if !owner.uses_canonical_diagnostics() {
            return None;
        }
        self.tsgo_check_slots
            .get_or_init(|| crate::checkerpool::tsgo_default_check_slots(self))
            .get(&file)
            .copied()
    }

    fn diagnostics_slot(&self, file: P<'db, SourceFile<'db>>) -> Option<(u32, bool)> {
        if self.skip_type_checking(file, false) {
            return None;
        }
        self.owner()?
            .compiler_checker_pool()?
            .diagnostics_slot(file)
            .map(|(i, collected)| (i as u32, collected))
    }

    fn hidden_by_ts_ignore(&self, diagnostic: P<'db, Diagnostic<'db>>) -> bool {
        diagnostic.file().is_some_and(|file| self.ts_ignore_hides(file, diagnostic))
    }
}

// Go `*compiler.Program` satisfies `modulespecifiers.ModuleSpecifierGenerationHost` structurally (its supertrait
// `OutputPathsHost` is implemented in program.rs); the node builder reaches it through
// `checker::Program::as_module_specifier_generation_host`.
impl<'db> tsrs_modulespecifiers::ModuleSpecifierGenerationHost<'db> for Program<'db> {
    fn get_symlink_cache(&self) -> &KnownSymlinks {
        Program::get_symlink_cache(self)
    }

    fn get_global_typings_cache_location(&self) -> String {
        Program::get_global_typings_cache_location(self).to_string()
    }

    fn get_project_reference_from_source(
        &self,
        path: &Path,
    ) -> Option<P<'db, tsrs_tsoptions::SourceOutputAndProjectReference<'db>>> {
        Program::get_project_reference_from_source(self, path)
    }

    fn get_redirect_targets(&self, path: &Path) -> Vec<String> {
        Program::get_redirect_targets(self, path).to_vec()
    }

    fn get_source_of_project_reference_if_output_included(
        &self,
        file: P<'db, SourceFile<'db>>,
    ) -> String {
        Program::get_source_of_project_reference_if_output_included(
            self,
            file.file_name(),
            file.path(),
        )
    }

    fn file_exists(&self, path: &str) -> bool {
        Program::file_exists(self, path)
    }

    fn get_nearest_ancestor_directory_with_package_json(&self, dirname: &str) -> String {
        Program::get_nearest_ancestor_directory_with_package_json(self, dirname)
    }

    fn get_package_json_info(
        &self,
        pkg_json_path: &str,
    ) -> Option<Arc<packagejson::InfoCacheEntry>> {
        Program::get_package_json_info(self, pkg_json_path)
    }

    fn get_default_resolution_mode_for_file(
        &self,
        file: P<'db, SourceFile<'db>>,
    ) -> ResolutionMode {
        Program::get_default_resolution_mode_for_file(self, file)
    }

    fn get_resolved_module_from_module_specifier(
        &self,
        file: P<'db, SourceFile<'db>>,
        module_specifier: P<'db, Node<'db>>,
    ) -> Option<P<'db, ResolvedModule<'db>>> {
        Program::get_resolved_module_from_module_specifier(self, file, module_specifier)
    }

    fn get_mode_for_usage_location(
        &self,
        file: P<'db, SourceFile<'db>>,
        module_specifier: P<'db, Node<'db>>,
    ) -> ResolutionMode {
        Program::get_mode_for_usage_location(self, file, module_specifier)
    }

    fn module_name_cache(
        &self,
        options: &tsrs_core::CompilerOptions,
    ) -> Option<&tsrs_modulespecifiers::ModuleNameCache> {
        std::ptr::eq(options, &raw const *self.options()).then_some(&self.module_name_cache)
    }
}
