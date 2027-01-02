// `impl checker.Program for *compiler.Program` (the Go assertion `var _ checker.Program = (*Program)(nil)`).

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{Diagnostic, Node, SourceFile, SourceFileMetaData};
use tsrs_core::tspath::Path;
use tsrs_core::{CompilerOptions, ModuleKind, P, ResolutionMode};
use tsrs_module::symlinks::KnownSymlinks;
use tsrs_module::{ModeAwareCache, ResolvedModule, packagejson};
use tsrs_pnp::pnpapi::PnpApi;
use tsrs_tsoptions::{ParsedCommandLine, SourceOutputAndProjectReference};

use crate::program::ProgramCore;

impl tsrs_checker::Program for ProgramCore {
    fn options(&self) -> P<CompilerOptions> {
        ProgramCore::options(self)
    }

    fn wants_suggestions(&self) -> bool {
        self.opts.suggestions
    }

    fn source_files(&self) -> &'static [P<SourceFile>] {
        self.files
    }

    fn js_emit_const_enum_names(&self) -> Option<&FxHashSet<&'static str>> {
        self.js_emit_const_enum_names.get()
    }

    fn bind_source_files(&self) {
        ProgramCore::bind_source_files(self);
    }

    fn file_exists(&self, file_name: &str) -> bool {
        ProgramCore::file_exists(self, file_name)
    }

    fn get_source_file(&self, file_name: &str) -> Option<P<SourceFile>> {
        ProgramCore::get_source_file(self, file_name)
    }

    fn get_source_file_for_resolved_module(&self, file_name: &str) -> Option<P<SourceFile>> {
        ProgramCore::get_source_file_for_resolved_module(self, file_name)
    }

    fn get_emit_module_format_of_file(&self, source_file: P<SourceFile>) -> ModuleKind {
        ProgramCore::get_emit_module_format_of_file(self, source_file)
    }

    fn get_emit_syntax_for_usage_location(
        &self,
        source_file: P<SourceFile>,
        usage_location: P<Node>,
    ) -> ResolutionMode {
        ProgramCore::get_emit_syntax_for_usage_location(self, source_file, usage_location)
    }

    fn get_implied_node_format_for_emit(&self, source_file: P<SourceFile>) -> ModuleKind {
        ProgramCore::get_implied_node_format_for_emit(self, source_file)
    }

    fn get_resolved_module(
        &self,
        current_source_file: P<SourceFile>,
        module_reference: &str,
        mode: ResolutionMode,
    ) -> Option<P<ResolvedModule>> {
        ProgramCore::get_resolved_module(self, current_source_file, module_reference, mode)
    }

    fn get_resolved_modules(&self) -> &FxHashMap<Path, ModeAwareCache<P<ResolvedModule>>> {
        ProgramCore::get_resolved_modules(self)
    }

    fn get_packages_map(&self) -> &FxHashMap<String, bool> {
        ProgramCore::get_packages_map(self)
    }

    fn get_source_file_meta_data(&self, path: &Path) -> SourceFileMetaData {
        ProgramCore::get_source_file_meta_data(self, path).clone()
    }

    fn get_jsx_runtime_import_specifier(&self, path: &Path) -> (String, Option<P<Node>>) {
        ProgramCore::get_jsx_runtime_import_specifier(self, path)
    }

    fn get_import_helpers_import_specifier(&self, path: &Path) -> Option<P<Node>> {
        ProgramCore::get_import_helpers_import_specifier(self, path)
    }

    fn source_file_may_be_emitted(&self, source_file: P<SourceFile>, force_dts_emit: bool) -> bool {
        ProgramCore::source_file_may_be_emitted(self, source_file, force_dts_emit)
    }

    fn is_source_file_default_library(&self, path: &Path) -> bool {
        ProgramCore::is_source_file_default_library(self, path)
    }

    fn get_project_reference_from_output_dts(
        &self,
        path: &Path,
    ) -> Option<P<SourceOutputAndProjectReference>> {
        ProgramCore::get_project_reference_from_output_dts(self, path)
    }

    fn get_project_reference_from_source(
        &self,
        path: &Path,
    ) -> Option<P<SourceOutputAndProjectReference>> {
        ProgramCore::get_project_reference_from_source(self, path)
    }

    fn get_redirect_for_resolution(&self, file: P<SourceFile>) -> Option<P<ParsedCommandLine>> {
        ProgramCore::get_redirect_for_resolution(self, file)
    }

    fn common_source_directory(&self) -> String {
        ProgramCore::common_source_directory(self).to_string()
    }

    fn use_case_sensitive_file_names(&self) -> bool {
        ProgramCore::use_case_sensitive_file_names(self)
    }

    fn get_current_directory(&self) -> String {
        ProgramCore::get_current_directory(self).to_string()
    }

    fn get_default_resolution_mode_for_file(&self, file: P<SourceFile>) -> ResolutionMode {
        ProgramCore::get_default_resolution_mode_for_file(self, file)
    }

    fn get_mode_for_usage_location(
        &self,
        file: P<SourceFile>,
        module_specifier: P<Node>,
    ) -> ResolutionMode {
        ProgramCore::get_mode_for_usage_location(self, file, module_specifier)
    }

    fn as_module_specifier_generation_host(
        &self,
    ) -> &dyn tsrs_modulespecifiers::ModuleSpecifierGenerationHost {
        self
    }

    fn tsgo_default_check_slot(&self, file: P<SourceFile>) -> Option<(u32, u32)> {
        if !self.uses_canonical_diagnostics() {
            return None;
        }
        self.tsgo_check_slots
            .get_or_init(|| crate::checkerpool::tsgo_default_check_slots(self))
            .get(&file)
            .copied()
    }

    fn diagnostics_slot(&self, file: P<SourceFile>) -> Option<(u32, bool)> {
        if self.skip_type_checking(file, false) {
            return None;
        }
        self.collected_files.get()?.slot(file).map(|(i, collected)| (i as u32, collected))
    }

    fn hidden_by_ts_ignore(&self, diagnostic: P<Diagnostic>) -> bool {
        diagnostic.file().is_some_and(|file| self.ts_ignore_hides(file, diagnostic))
    }
}

// Go `*compiler.Program` satisfies `modulespecifiers.ModuleSpecifierGenerationHost` structurally (its supertrait
// `OutputPathsHost` is implemented in program.rs); the node builder reaches it through
// `checker::Program::as_module_specifier_generation_host`.
impl tsrs_modulespecifiers::ModuleSpecifierGenerationHost for ProgramCore {
    // program.go, which the reference's Program forwards from its host.
    fn pnp_api(&self) -> Option<&PnpApi> {
        ProgramCore::pnp_api(self)
    }

    fn get_symlink_cache(&self) -> P<KnownSymlinks> {
        ProgramCore::get_symlink_cache(self)
    }

    fn get_global_typings_cache_location(&self) -> String {
        ProgramCore::get_global_typings_cache_location(self).to_string()
    }

    fn get_project_reference_from_source(
        &self,
        path: &Path,
    ) -> Option<P<tsrs_tsoptions::SourceOutputAndProjectReference>> {
        ProgramCore::get_project_reference_from_source(self, path)
    }

    fn get_redirect_targets(&self, path: &Path) -> Vec<String> {
        ProgramCore::get_redirect_targets(self, path).to_vec()
    }

    fn get_source_of_project_reference_if_output_included(&self, file: P<SourceFile>) -> String {
        ProgramCore::get_source_of_project_reference_if_output_included(
            self,
            file.file_name(),
            file.path(),
        )
    }

    fn file_exists(&self, path: &str) -> bool {
        ProgramCore::file_exists(self, path)
    }

    fn get_nearest_ancestor_directory_with_package_json(&self, dirname: &str) -> String {
        ProgramCore::get_nearest_ancestor_directory_with_package_json(self, dirname)
    }

    fn get_package_json_info(&self, pkg_json_path: &str) -> Option<P<packagejson::InfoCacheEntry>> {
        ProgramCore::get_package_json_info(self, pkg_json_path)
    }

    fn get_default_resolution_mode_for_file(&self, file: P<SourceFile>) -> ResolutionMode {
        ProgramCore::get_default_resolution_mode_for_file(self, file)
    }

    fn get_resolved_module_from_module_specifier(
        &self,
        file: P<SourceFile>,
        module_specifier: P<Node>,
    ) -> Option<P<ResolvedModule>> {
        ProgramCore::get_resolved_module_from_module_specifier(self, file, module_specifier)
    }

    fn get_mode_for_usage_location(
        &self,
        file: P<SourceFile>,
        module_specifier: P<Node>,
    ) -> ResolutionMode {
        ProgramCore::get_mode_for_usage_location(self, file, module_specifier)
    }

    fn module_name_cache(
        &self,
        options: &tsrs_core::CompilerOptions,
    ) -> Option<&tsrs_modulespecifiers::ModuleNameCache> {
        std::ptr::eq(options, &raw const *self.options()).then_some(&self.module_name_cache)
    }
}
