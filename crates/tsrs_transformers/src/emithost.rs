// Port of printer/emithost.go. Go keeps this interface in package `printer`; it lives here because its
// `GetEmitResolver` returns `Resolver`, which is defined in this crate (tsrs_printer does not depend on the checker).

use crate::*;

// The host stays on the checker worker that owns the file's emit context.
// emithost.go:11
pub trait EmitHost<'db, R = Resolver<'db>> {
    fn options(&self) -> P<'db, CompilerOptions>;
    fn content_mapper_extension_rewrites(&self) -> Vec<tsrs_core::tspath::ExtensionRewrite>;
    fn content_mapper_extension_for_file_name(&self, file_name: &str) -> String;
    fn use_case_sensitive_file_names(&self) -> bool;
    fn get_current_directory(&self) -> &str;
    fn common_source_directory(&self) -> String;
    fn is_emit_blocked(&self, file: &str) -> bool;
    fn write_file(&self, file_name: &str, text: &str) -> Result<(), String>;
    fn get_emit_module_format_of_file(&self, file: P<'db, SourceFile<'db>>) -> ModuleKind;
    fn get_emit_resolver(&self) -> R;
    fn is_source_file_from_external_library(&self, file: P<'db, SourceFile<'db>>) -> bool;
}
