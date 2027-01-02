use std::fmt;
use std::sync::Arc;

use bitflags::bitflags;
use tsrs_ast::Diagnostic;
use tsrs_core::tspath;
use tsrs_core::{CompilerOptions, P, PackedStr, ResolutionMode};
use tsrs_pnp::pnpapi::PnpApi;
use tsrs_vfs::FS;

use crate::cache::ResolutionData;
use crate::resolver::DiagAndArgs;

pub trait ResolutionHost: Send + Sync {
    fn fs(&self) -> &dyn FS;
    fn get_current_directory(&self) -> &str;

    /// The Yarn Plug'n'Play API when the project is installed that way; a host without one resolves
    /// through `node_modules`, which is what every host did before `PnP` existed.
    fn pnp_api(&self) -> Option<&PnpApi> {
        None
    }
}

/// The host of a resolver: borrowed for the resolver's life, or shared with the program that owns it.
#[derive(Clone)]
pub enum ResolutionHostRef<'h> {
    Borrowed(&'h dyn ResolutionHost),
    Shared(Arc<dyn ResolutionHost>),
}

impl<'h> std::ops::Deref for ResolutionHostRef<'h> {
    type Target = dyn ResolutionHost + 'h;
    fn deref(&self) -> &Self::Target {
        match self {
            ResolutionHostRef::Borrowed(host) => *host,
            ResolutionHostRef::Shared(host) => &**host,
        }
    }
}

pub trait Resolver: Send + Sync {
    fn resolve_module_name(
        &self,
        module_name: &str,
        containing_file: &str,
        resolution_mode: ResolutionMode,
        redirected_reference: Option<&dyn ResolvedProjectReference>,
    ) -> Result<(P<ResolvedModule>, Vec<DiagAndArgs>), String>;
    fn resolve_module_name_from_directory(
        &self,
        module_name: &str,
        containing_directory: &str,
        resolution_mode: ResolutionMode,
    ) -> Result<(P<ResolvedModule>, Vec<DiagAndArgs>), String>;
    fn resolve_type_reference_directive(
        &self,
        type_reference_directive_name: &str,
        containing_file: &str,
        resolution_mode: ResolutionMode,
        redirected_reference: Option<&dyn ResolvedProjectReference>,
    ) -> (P<ResolvedTypeReferenceDirective>, Vec<DiagAndArgs>);
    fn get_resolution_data(&self) -> P<ResolutionData>;
}

// Four-byte alignment lets a key and a compressed result handle share a 16-byte bucket.
// Read the packed name by value. Equality and hashing use its text, just like a borrowed lookup.
#[repr(C, packed(4))]
#[derive(Clone, Copy, Debug)]
pub struct ModeAwareCacheKey {
    name: PackedStr,
    pub mode: ResolutionMode,
}

impl ModeAwareCacheKey {
    pub fn new(name: &'static str, mode: ResolutionMode) -> Self {
        Self { name: PackedStr::new(name), mode }
    }

    pub fn name(self) -> &'static str {
        self.name.as_str()
    }
}

impl PartialEq for ModeAwareCacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.name() == other.name() && self.mode == other.mode
    }
}

impl Eq for ModeAwareCacheKey {}

impl std::hash::Hash for ModeAwareCacheKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name().hash(state);
        self.mode.hash(state);
    }
}

const _: () = assert!(size_of::<ModeAwareCacheKey>() == 12);

pub trait ResolvedProjectReference: Send + Sync {
    fn mapper_extensions(&self) -> Vec<String> {
        Vec::new()
    }
    fn mapper_matcher(&self) -> Option<&dyn ContentMapperFileMatcher> {
        None
    }
    fn config_name(&self) -> &str;
    fn compiler_options(&self) -> Option<P<CompilerOptions>>;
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
pub struct PackageId {
    pub name: &'static str,
    pub sub_module_name: &'static str,
    pub version: &'static str,
    pub peer_dependencies: &'static str,
}

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}{}", self.package_name(), self.version, self.peer_dependencies)
    }
}

impl PackageId {
    fn package_name(&self) -> String {
        if !self.sub_module_name.is_empty() {
            return format!("{}/{}", self.name, self.sub_module_name);
        }
        self.name.to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ResolvedModuleBuilder {
    pub resolution_diagnostics: &'static [P<Diagnostic>],
    pub resolved_file_name: &'static str,
    pub original_path: &'static str,
    pub extension: &'static str,
    pub resolved_using_ts_extension: bool,
    pub resolved_using_extra_extensions: bool,
    pub package_id: PackageId,
    pub is_external_library_import: bool,
    pub is_custom_resolution: bool,
    pub alternate_result: &'static str,
    /// A file found during a failed resolution that was skipped because its content mapper extension is outside
    /// every mapper's include.
    pub unclaimed_content_mapper_file: &'static str,
}

impl ResolvedModuleBuilder {
    pub fn is_resolved(&self) -> bool {
        !self.resolved_file_name.is_empty()
    }

    pub fn finish(self) -> ResolvedModule {
        let extra = ResolvedModuleExtra {
            package_id: self.package_id,
            original_path: self.original_path,
            resolution_diagnostics: self.resolution_diagnostics,
            alternate_result: self.alternate_result,
            unclaimed_content_mapper_file: self.unclaimed_content_mapper_file,
        };
        let result = ResolvedModule {
            resolved_file_name: self.resolved_file_name,
            extension: PackedStr::new(self.extension),
            resolved_using_ts_extension: self.resolved_using_ts_extension,
            resolved_using_extra_extensions: self.resolved_using_extra_extensions,
            is_external_library_import: self.is_external_library_import,
            is_custom_resolution: self.is_custom_resolution,
            extra: (extra != EMPTY_MODULE_EXTRA).then(|| P::new(extra)),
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
pub struct ResolvedModule {
    pub resolved_file_name: &'static str,
    extension: PackedStr,
    pub resolved_using_ts_extension: bool,
    pub resolved_using_extra_extensions: bool,
    pub is_external_library_import: bool,
    pub is_custom_resolution: bool,
    extra: Option<P<ResolvedModuleExtra>>,
}

const _: () = {
    if std::mem::size_of::<P<ResolvedModule>>() == 4 && cfg!(target_pointer_width = "64") {
        assert!(std::mem::size_of::<ResolvedModule>() == 32);
    }
};

#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedModuleExtra {
    pub package_id: PackageId,
    pub original_path: &'static str,
    pub resolution_diagnostics: &'static [P<Diagnostic>],
    pub alternate_result: &'static str,
    pub unclaimed_content_mapper_file: &'static str,
}

static EMPTY_MODULE_EXTRA: ResolvedModuleExtra = ResolvedModuleExtra {
    package_id: PackageId { name: "", sub_module_name: "", version: "", peer_dependencies: "" },
    original_path: "",
    resolution_diagnostics: &[],
    alternate_result: "",
    unclaimed_content_mapper_file: "",
};

impl Default for ResolvedModule {
    fn default() -> Self {
        ResolvedModuleBuilder::default().finish()
    }
}

impl std::ops::Deref for ResolvedModule {
    type Target = ResolvedModuleExtra;

    fn deref(&self) -> &Self::Target {
        self.extra.as_deref().unwrap_or(&EMPTY_MODULE_EXTRA)
    }
}

impl ResolvedModule {
    pub fn extension(&self) -> &'static str {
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
pub struct ResolvedTypeReferenceDirective {
    pub resolution_diagnostics: &'static [P<Diagnostic>],
    pub primary: bool,
    pub resolved_file_name: &'static str,
    pub original_path: &'static str,
    pub package_id: PackageId,
    pub is_external_library_import: bool,
}

impl ResolvedTypeReferenceDirective {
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
    pub(crate) fn array(self) -> Vec<&'static str> {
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
