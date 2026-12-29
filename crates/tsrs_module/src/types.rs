use std::fmt;
use std::sync::Arc;

use bitflags::bitflags;
use tsrs_ast::Diagnostic;
use tsrs_core::tspath;
use tsrs_core::{CompilerOptions, P, PackedStr, ResolutionMode};
use tsrs_vfs::FS;

use crate::cache::ResolutionData;
use crate::resolver::DiagAndArgs;

pub trait ResolutionHost<'db>: Send + Sync {
    fn fs(&self) -> &dyn FS;
    fn get_current_directory(&self) -> &str;
}

pub trait Resolver<'db>: Send + Sync {
    fn resolve_module_name(
        &self,
        module_name: &str,
        containing_file: &str,
        resolution_mode: ResolutionMode,
        redirected_reference: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String>;
    fn resolve_module_name_from_directory(
        &self,
        module_name: &str,
        containing_directory: &str,
        resolution_mode: ResolutionMode,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String>;
    fn resolve_type_reference_directive(
        &self,
        type_reference_directive_name: &str,
        containing_file: &str,
        resolution_mode: ResolutionMode,
        redirected_reference: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> (P<'db, ResolvedTypeReferenceDirective<'db>>, Vec<DiagAndArgs>);
    fn get_resolution_data(&self) -> Arc<ResolutionData<'db>>;
}

// Four-byte alignment lets a key and a compressed result handle share a 16-byte bucket.
// Borrow the immutable descriptor. Equality and hashing use its text.
#[repr(C, packed(4))]
#[derive(Clone, Copy, Debug)]
pub struct ModeAwareCacheKey<'db> {
    name: &'db PackedStr<'db>,
    pub mode: ResolutionMode,
}

impl<'db> ModeAwareCacheKey<'db> {
    pub fn new(db: tsrs_ast::Db<'db>, name: &'db str, mode: ResolutionMode) -> Self {
        let text = PackedStr::new(db, name);
        Self { name: db.local().alloc_ref_dropless(text), mode }
    }

    #[inline]
    pub fn for_import(
        db: tsrs_ast::Db<'db>,
        entry: P<'db, tsrs_ast::Node<'db>>,
        mode: ResolutionMode,
    ) -> Self {
        if entry.kind() == tsrs_ast::Kind::StringLiteral {
            let name = &entry.into_ref().as_string_literal().literal_like_node_base.text;
            Self { name, mode }
        } else {
            Self::new(db, entry.text(), mode)
        }
    }

    pub fn name(&self) -> &'db str {
        self.name.as_str()
    }
}

impl PartialEq for ModeAwareCacheKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.name() == other.name() && self.mode == other.mode
    }
}

impl Eq for ModeAwareCacheKey<'_> {}

impl std::hash::Hash for ModeAwareCacheKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name().hash(state);
        self.mode.hash(state);
    }
}

const _: () = assert!(
    size_of::<ModeAwareCacheKey>() == if cfg!(target_pointer_width = "64") { 12 } else { 8 }
);

pub trait ResolvedProjectReference<'db>: Send + Sync {
    fn mapper_extensions(&self) -> Vec<String> {
        Vec::new()
    }
    fn mapper_matcher(&self) -> Option<&dyn ContentMapperFileMatcher> {
        None
    }
    fn config_name(&self) -> &str;
    fn compiler_options(&self) -> Option<P<'db, CompilerOptions>>;
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
    pub struct NodeResolutionFeatures: u32 {
        const Imports = 1 << 0;
        const SelfName = 1 << 1;
        const Exports = 1 << 2;
        const ExportsPatternTrailers = 1 << 3;
        // allowing `#/` root imports in package.json imports field
        // not supported until mass adoption - https://github.com/nodejs/node/pull/60864
        const ImportsPatternRoot = 1 << 4;

        const None = 0;
        const All = Self::Imports.bits() | Self::SelfName.bits() | Self::Exports.bits() | Self::ExportsPatternTrailers.bits() | Self::ImportsPatternRoot.bits();
        const Node16Default = Self::Imports.bits() | Self::SelfName.bits() | Self::Exports.bits() | Self::ExportsPatternTrailers.bits();
        const NodeNextDefault = Self::All.bits();
        const BundlerDefault = Self::Imports.bits() | Self::SelfName.bits() | Self::Exports.bits() | Self::ExportsPatternTrailers.bits() | Self::ImportsPatternRoot.bits();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub struct PackageId<'db> {
    pub name: &'db str,
    pub sub_module_name: &'db str,
    pub version: &'db str,
    pub peer_dependencies: &'db str,
}

impl fmt::Display for PackageId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}{}", self.package_name(), self.version, self.peer_dependencies)
    }
}

impl PackageId<'_> {
    fn package_name(&self) -> String {
        if !self.sub_module_name.is_empty() {
            return format!("{}/{}", self.name, self.sub_module_name);
        }
        self.name.to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ResolvedModuleBuilder<'db> {
    pub resolution_diagnostics: &'db [P<'db, Diagnostic<'db>>],
    pub resolved_file_name: &'db str,
    pub original_path: &'db str,
    pub extension: &'db str,
    pub resolved_using_ts_extension: bool,
    pub resolved_using_extra_extensions: bool,
    pub package_id: PackageId<'db>,
    pub is_external_library_import: bool,
    pub is_custom_resolution: bool,
    pub alternate_result: &'db str,
    /// A file found during a failed resolution that was skipped because its content mapper extension is outside
    /// every mapper's include.
    pub unclaimed_content_mapper_file: &'db str,
}

impl<'db> ResolvedModuleBuilder<'db> {
    pub fn is_resolved(&self) -> bool {
        !self.resolved_file_name.is_empty()
    }

    pub fn finish(self, db: tsrs_ast::Db<'db>) -> ResolvedModule<'db> {
        let extra = ResolvedModuleExtra {
            package_id: self.package_id,
            original_path: self.original_path,
            resolution_diagnostics: self.resolution_diagnostics,
            alternate_result: self.alternate_result,
            unclaimed_content_mapper_file: self.unclaimed_content_mapper_file,
        };
        let result = ResolvedModule {
            resolved_file_name: self.resolved_file_name,
            extension: PackedStr::new(db, self.extension),
            resolved_using_ts_extension: self.resolved_using_ts_extension,
            resolved_using_extra_extensions: self.resolved_using_extra_extensions,
            is_external_library_import: self.is_external_library_import,
            is_custom_resolution: self.is_custom_resolution,
            extra: (extra != ResolvedModuleExtra::EMPTY).then(|| P::new(db, extra)),
        };
        debug_assert_eq!(result.package_id, self.package_id);
        debug_assert_eq!(result.original_path, self.original_path);
        debug_assert_eq!(result.extension(), self.extension);
        result
    }
}

// Most imports resolve to a local file with no package, symlink or diagnostics. Keep the
// uncommon fields together and share their empty values across those resolutions.
#[derive(Clone, Debug)]
pub struct ResolvedModule<'db> {
    pub resolved_file_name: &'db str,
    extension: PackedStr<'db>,
    pub resolved_using_ts_extension: bool,
    pub resolved_using_extra_extensions: bool,
    pub is_external_library_import: bool,
    pub is_custom_resolution: bool,
    extra: Option<P<'db, ResolvedModuleExtra<'db>>>,
}

const _: () = {
    if std::mem::size_of::<P<'static, ResolvedModule<'static>>>() == 4
        && cfg!(target_pointer_width = "64")
    {
        assert!(std::mem::size_of::<ResolvedModule>() == 32);
    }
};

#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedModuleExtra<'db> {
    pub package_id: PackageId<'db>,
    pub original_path: &'db str,
    pub resolution_diagnostics: &'db [P<'db, Diagnostic<'db>>],
    pub alternate_result: &'db str,
    pub unclaimed_content_mapper_file: &'db str,
}

impl ResolvedModuleExtra<'_> {
    const EMPTY: Self = ResolvedModuleExtra {
        package_id: PackageId { name: "", sub_module_name: "", version: "", peer_dependencies: "" },
        original_path: "",
        resolution_diagnostics: &[],
        alternate_result: "",
        unclaimed_content_mapper_file: "",
    };
}

impl Default for ResolvedModule<'_> {
    fn default() -> Self {
        Self {
            resolved_file_name: "",
            extension: PackedStr::empty(),
            resolved_using_ts_extension: false,
            resolved_using_extra_extensions: false,
            is_external_library_import: false,
            is_custom_resolution: false,
            extra: None,
        }
    }
}

impl<'db> std::ops::Deref for ResolvedModule<'db> {
    type Target = ResolvedModuleExtra<'db>;

    fn deref(&self) -> &Self::Target {
        self.extra.as_deref().unwrap_or(&ResolvedModuleExtra::EMPTY)
    }
}

impl<'db> ResolvedModule<'db> {
    pub fn extension(&self) -> &'db str {
        self.extension.as_str()
    }

    pub fn is_resolved(&self) -> bool {
        !self.resolved_file_name.is_empty()
    }
}

/// Go `*contentmapper.FileMatcher` as module resolution reads it. `tsrs_tsoptions` owns the matcher (and depends on
/// this crate), so it implements this trait; a resolver without one is Go's nil matcher.
pub trait ContentMapperFileMatcher: Send + Sync {
    /// Go `HasRegisteredExtension`: whether any mapper registers the file's extension.
    fn has_registered_extension(&self, file_name: &str) -> bool;
    /// Go `IsUnclaimed`: whether a registered extension matches but no mapper claims the file.
    fn is_unclaimed(&self, file_name: &str) -> bool;
    /// What decides this matcher's answers (empty when it has no mappers), for `module_resolution_inputs_key`.
    fn resolution_inputs_key(&self) -> String;
}

#[derive(Clone, Debug, Default)]
pub struct ResolvedTypeReferenceDirective<'db> {
    pub resolution_diagnostics: &'db [P<'db, Diagnostic<'db>>],
    pub primary: bool,
    pub resolved_file_name: &'db str,
    pub original_path: &'db str,
    pub package_id: PackageId<'db>,
    pub is_external_library_import: bool,
}

impl ResolvedTypeReferenceDirective<'_> {
    pub fn is_resolved(&self) -> bool {
        !self.resolved_file_name.is_empty()
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
    pub(crate) struct Extensions: u32 {
        const TypeScript = 1 << 0;
        const JavaScript = 1 << 1;
        const Declaration = 1 << 2;
        const Json = 1 << 3;

        const ImplementationFiles = Self::TypeScript.bits() | Self::JavaScript.bits();
    }
}

impl fmt::Display for Extensions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut result: Vec<&str> = Vec::with_capacity(self.bits().count_ones() as usize);
        if self.intersects(Extensions::TypeScript) {
            result.push("TypeScript");
        }
        if self.intersects(Extensions::JavaScript) {
            result.push("JavaScript");
        }
        if self.intersects(Extensions::Declaration) {
            result.push("Declaration");
        }
        if self.intersects(Extensions::Json) {
            result.push("JSON");
        }
        f.write_str(&result.join(", "))
    }
}

impl Extensions {
    pub(crate) fn array<'db>(self) -> Vec<&'db str> {
        let mut result = Vec::new();
        if self.intersects(Extensions::TypeScript) {
            result.extend_from_slice(tspath::SUPPORTED_TS_IMPLEMENTATION_EXTENSIONS);
        }
        if self.intersects(Extensions::JavaScript) {
            result.extend_from_slice(tspath::SUPPORTED_JS_EXTENSIONS_FLAT);
        }
        if self.intersects(Extensions::Declaration) {
            result.extend_from_slice(tspath::SUPPORTED_DECLARATION_EXTENSIONS);
        }
        if self.intersects(Extensions::Json) {
            result.push(tspath::EXTENSION_JSON);
        }
        result
    }
}
