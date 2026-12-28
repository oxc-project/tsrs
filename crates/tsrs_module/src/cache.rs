use std::ops::Deref;
use std::sync::Arc;
use std::sync::OnceLock;

use hashbrown::{Equivalent, HashMap};
use rustc_hash::FxBuildHasher;
use tsrs_core::collections::{OrderedMap, SyncMap};
use tsrs_core::tspath::Path;
use tsrs_core::{CompilerOptions, P, ResolutionMode};

use crate::packagejson::{self, InfoCache, InfoCacheEntry};
use crate::resolver::{DefaultResolver, ParsedPatterns, ResolverOptions, try_parse_patterns};
use crate::types::{
    ContentMapperFileMatcher, ModeAwareCacheKey, PackageId, ResolutionHost, ResolvedModule,
    ResolvedModuleBuilder, ResolvedProjectReference, ResolvedTypeReferenceDirective,
};

pub type ModeAwareCache<'db, T> = HashMap<ModeAwareCacheKey<'db>, T, FxBuildHasher>;

#[derive(Hash)]
struct ModeAwareCacheLookup<'a> {
    name: &'a str,
    mode: ResolutionMode,
}

impl<'db> Equivalent<ModeAwareCacheKey<'db>> for ModeAwareCacheLookup<'_> {
    fn equivalent(&self, key: &ModeAwareCacheKey<'db>) -> bool {
        self.name == key.name() && self.mode == key.mode
    }
}

/// Looks up a mode-aware cache without allocating or requiring a static name.
pub fn mode_aware_cache_get<'a, T>(
    cache: &'a ModeAwareCache<'_, T>,
    name: &str,
    mode: ResolutionMode,
) -> Option<&'a T> {
    cache.get(&ModeAwareCacheLookup { name, mode })
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModuleResolutionCacheKey {
    pub(crate) containing_directory: String,
    pub(crate) module_name: String,
    pub(crate) resolution_mode: ResolutionMode,
    pub(crate) redirect_config_name: String,
}

/// The key's fields as borrowed values: a lookup builds this from the resolver's arguments instead of an owned
/// key, so a cache hit (most resolutions in a program) allocates nothing.
///
/// The owned key and the borrowed view
/// hash and compare through the same tuple.
pub trait ModuleResolutionKey {
    fn parts(&self) -> (&str, &str, ResolutionMode, &str);
}

impl ModuleResolutionKey for ModuleResolutionCacheKey {
    fn parts(&self) -> (&str, &str, ResolutionMode, &str) {
        (
            &self.containing_directory,
            &self.module_name,
            self.resolution_mode,
            &self.redirect_config_name,
        )
    }
}

impl ModuleResolutionKey for (&str, &str, ResolutionMode, &str) {
    fn parts(&self) -> (&str, &str, ResolutionMode, &str) {
        *self
    }
}

impl std::hash::Hash for ModuleResolutionCacheKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl std::hash::Hash for dyn ModuleResolutionKey + '_ {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl PartialEq for dyn ModuleResolutionKey + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn ModuleResolutionKey + '_ {}

impl<'a> std::borrow::Borrow<dyn ModuleResolutionKey + 'a> for ModuleResolutionCacheKey {
    fn borrow(&self) -> &(dyn ModuleResolutionKey + 'a) {
        self
    }
}

#[derive(Default)]
pub struct ModuleResolutionCache<'db> {
    cache: SyncMap<ModuleResolutionCacheKey, P<'db, ResolvedModule<'db>>>,
}

impl<'db> ModuleResolutionCache<'db> {
    pub fn size(&self) -> usize {
        self.cache.size()
    }

    /// A lookup by the key's fields, without building an owned key.
    pub(crate) fn get_parts(
        &self,
        containing_directory: &str,
        module_name: &str,
        resolution_mode: ResolutionMode,
        redirect_config_name: &str,
    ) -> Option<P<'db, ResolvedModule<'db>>> {
        let key = (containing_directory, module_name, resolution_mode, redirect_config_name);
        self.cache.load(&key as &dyn ModuleResolutionKey)
    }

    pub(crate) fn set(&self, key: ModuleResolutionCacheKey, value: P<'db, ResolvedModule<'db>>) {
        self.cache.load_or_store(key, value);
    }
}

/// Module resolutions shared by the programs of one request whose resolution inputs match.
///
/// Programs match when their `module_resolution_inputs_key`s do, as in a lint request over many tsconfigs. A
/// program's own cache lives in its loader regions and goes with it; entries here are copied into a region of this
/// cache's own, so they outlive the program that resolved them and are freed with the cache.
#[derive(Default)]
pub struct SharedModuleResolutionCache<'db> {
    cache: ModuleResolutionCache<'db>,
    entries_region: OnceLock<tsrs_core::arena::Region>,
}

impl<'db> SharedModuleResolutionCache<'db> {
    pub fn size(&self) -> usize {
        self.cache.size()
    }

    pub(crate) fn get_parts(
        &self,
        containing_directory: &str,
        module_name: &str,
        resolution_mode: ResolutionMode,
        redirect_config_name: &str,
    ) -> Option<P<'db, ResolvedModule<'db>>> {
        self.cache.get_parts(
            containing_directory,
            module_name,
            resolution_mode,
            redirect_config_name,
        )
    }

    /// Stores a copy of `resolved` in this cache's region. A resolution with diagnostics is not shared: its
    /// diagnostics point into the resolving program's regions.
    pub(crate) fn store(
        &self,
        db: tsrs_ast::Db<'db>,
        key: ModuleResolutionCacheKey,
        resolved: &ResolvedModule<'db>,
    ) {
        if !resolved.resolution_diagnostics.is_empty() {
            return;
        }
        let region = self
            .entries_region
            .get_or_init(|| tsrs_core::arena::Region::new_small_long_lived(16 << 10));
        // Entered only to copy the entry, never while resolving or reading files.
        let _scope = region.enter();
        let copy = |s: &'db str| if s.is_empty() { "" } else { tsrs_core::alloc_str(db, s) };
        let entry = P::new(
            db,
            ResolvedModuleBuilder {
                resolution_diagnostics: &[],
                resolved_file_name: copy(resolved.resolved_file_name),
                original_path: copy(resolved.original_path),
                extension: copy(resolved.extension()),
                resolved_using_ts_extension: resolved.resolved_using_ts_extension,
                resolved_using_extra_extensions: resolved.resolved_using_extra_extensions,
                package_id: PackageId {
                    name: copy(resolved.package_id.name),
                    sub_module_name: copy(resolved.package_id.sub_module_name),
                    version: copy(resolved.package_id.version),
                    peer_dependencies: copy(resolved.package_id.peer_dependencies),
                },
                is_external_library_import: resolved.is_external_library_import,
                is_custom_resolution: resolved.is_custom_resolution,
                alternate_result: copy(resolved.alternate_result),
                unclaimed_content_mapper_file: copy(resolved.unclaimed_content_mapper_file),
            }
            .finish(db),
        );
        self.cache.set(key, entry);
    }
}

/// What a module resolution depends on besides its cache key and the file system.
///
/// Two resolvers with equal keys resolve every `ModuleResolutionCacheKey` the same way, so they can share a
/// `SharedModuleResolutionCache`. Covers the compiler options module resolution reads and those TypeScript marks
/// `affectsModuleResolution`, and the resolver's own settings (with its content mapper includes), except the config file and output directories: only
/// `exports` and `imports` targets outside `node_modules` depend on those (outDir can map them back to the sources),
/// and such a resolution is not shared (`read_project_layout`). Project references are not covered (their redirects
/// change the host): the caller keys them, with `disableSourceOfProjectReferenceRedirect`. The host's current directory
/// counts only through the `paths` base it can supply: resolution otherwise uses it to make an absolute containing
/// directory absolute again and to compare absolute paths.
pub fn module_resolution_inputs_key(opts: &ResolverOptions<'_, '_>) -> String {
    let o = &*opts.compiler_options;
    let current_directory = opts.host.get_current_directory();
    format!(
        "{:?}",
        (
            (
                o.get_module_resolution_kind(),
                o.module,
                o.target,
                o.module_detection,
                o.module_suffixes.as_deref(),
                o.custom_conditions.as_deref(),
            ),
            (
                o.base_url.as_str(),
                o.paths.as_deref(),
                o.get_paths_base_path(current_directory),
                o.root_dirs.as_deref(),
                o.type_roots.as_deref(),
            ),
            (
                o.resolve_package_json_exports,
                o.resolve_package_json_imports,
                o.resolve_json_module,
                o.allow_js,
                o.check_js,
                o.allow_arbitrary_extensions,
                o.allow_importing_ts_extensions,
                o.rewrite_relative_import_extensions,
                o.preserve_symlinks,
                o.no_dts_resolution,
                o.no_resolve,
                o.force_consistent_casing_in_file_names,
            ),
            (o.max_node_module_js_depth, o.jsx, o.jsx_import_source.as_str()),
            (
                &opts.typings_location,
                &opts.project_name,
                &opts.extra_extensions,
                &opts.mapped_project_sources,
                opts.content_mapper_file_matcher
                    .as_deref()
                    .map(ContentMapperFileMatcher::resolution_inputs_key),
            ),
        )
    )
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeRefDirectiveResolutionCacheKey {
    pub(crate) containing_directory: String,
    pub(crate) type_reference_name: String,
    pub(crate) resolution_mode: ResolutionMode,
    pub(crate) redirect_config_name: String,
    pub(crate) from_inferred_types_containing_file: bool,
}

#[derive(Default)]
pub struct TypeRefDirectiveResolutionCache<'db> {
    cache: SyncMap<TypeRefDirectiveResolutionCacheKey, P<'db, ResolvedTypeReferenceDirective<'db>>>,
}

impl<'db> TypeRefDirectiveResolutionCache<'db> {
    pub fn size(&self) -> usize {
        self.cache.size()
    }

    pub(crate) fn get(
        &self,
        key: &TypeRefDirectiveResolutionCacheKey,
    ) -> Option<P<'db, ResolvedTypeReferenceDirective<'db>>> {
        self.cache.load(key)
    }

    pub(crate) fn set(
        &self,
        key: TypeRefDirectiveResolutionCacheKey,
        value: P<'db, ResolvedTypeReferenceDirective<'db>>,
    ) {
        self.cache.store(key, value);
    }
}

// Keyed by the identity (address) of the path mappings, like Go's pointer key.
#[derive(Default)]
pub struct ParsedPatternsCache<'db> {
    cache: SyncMap<usize, P<'db, ParsedPatterns>>,
}

impl<'db> ParsedPatternsCache<'db> {
    pub fn size(&self) -> usize {
        self.cache.size()
    }

    pub(crate) fn get<V>(
        &self,
        db: tsrs_ast::Db<'db>,
        path_mappings: Option<&OrderedMap<String, V>>,
    ) -> P<'db, ParsedPatterns> {
        let key =
            path_mappings.map_or(0, |m| std::ptr::from_ref::<OrderedMap<String, V>>(m) as usize);
        match self.cache.load(&key) {
            Some(patterns) => patterns,
            None => {
                self.cache.load_or_store(key, P::new_owned(db, try_parse_patterns(path_mappings))).0
            }
        }
    }
}

pub struct ResolutionData<'db> {
    pub db: tsrs_ast::Db<'db>,
    pub(crate) compiler_options: P<'db, CompilerOptions>,
    pub(crate) typings_location: String,
    pub(crate) project_name: String,
    pub(crate) extra_extensions: Vec<String>,
    pub(crate) all_content_mapper_extensions: Vec<String>,
    pub(crate) mapped_project_sources: Option<std::sync::Arc<crate::MappedProjectSources>>,
    pub(crate) content_mapper_file_matcher: Option<std::sync::Arc<dyn ContentMapperFileMatcher>>,

    pub(crate) package_json_info_cache: Arc<InfoCache>,
}

pub(crate) fn new_resolution_data<'db>(
    db: tsrs_ast::Db<'db>,
    opts: ResolverOptions<'db, '_>,
) -> Arc<ResolutionData<'db>> {
    let package_json_info_cache = match opts.package_json_cache {
        Some(cache) => cache,
        None => Arc::new(packagejson::new_info_cache(
            opts.host.get_current_directory(),
            opts.host.fs().use_case_sensitive_file_names(),
        )),
    };
    let mut all_content_mapper_extensions = opts.extra_extensions.clone();
    if let Some(mapped) = &opts.mapped_project_sources {
        for extension in &mapped.extensions {
            if !all_content_mapper_extensions.contains(extension) {
                all_content_mapper_extensions.push(extension.clone());
            }
        }
    }
    Arc::new(ResolutionData {
        db,
        all_content_mapper_extensions,
        mapped_project_sources: opts.mapped_project_sources,
        compiler_options: opts.compiler_options,
        typings_location: opts.typings_location,
        project_name: opts.project_name,
        extra_extensions: opts.extra_extensions,
        content_mapper_file_matcher: opts.content_mapper_file_matcher,
        package_json_info_cache,
    })
}

impl<'db> ResolutionData<'db> {
    // Clone copies the package-json cache table without copying its entries.
    pub fn clone_data(&self, db: tsrs_ast::Db<'db>) -> Arc<ResolutionData<'db>> {
        Arc::new(ResolutionData {
            db,
            compiler_options: self.compiler_options,
            typings_location: self.typings_location.clone(),
            project_name: self.project_name.clone(),
            extra_extensions: self.extra_extensions.clone(),
            all_content_mapper_extensions: self.all_content_mapper_extensions.clone(),
            mapped_project_sources: self.mapped_project_sources.clone(),
            content_mapper_file_matcher: self.content_mapper_file_matcher.clone(),
            package_json_info_cache: Arc::new(self.package_json_info_cache.clone_cache()),
        })
    }

    pub fn package_json_cache_entries(&self, f: impl FnMut(&Path, &Arc<InfoCacheEntry>) -> bool) {
        self.package_json_info_cache.range(f);
    }

    pub fn new_resolver<'s>(
        data: Arc<Self>,
        host: &'s dyn ResolutionHost<'db>,
    ) -> DefaultResolver<'db, 's> {
        DefaultResolver::new_from_resolution_data(data, crate::ResolverHost::Borrowed(host))
    }
}

pub(crate) fn get_redirect_config_name(
    redirect: Option<&dyn ResolvedProjectReference<'_>>,
) -> String {
    redirect_config_name(redirect).to_string()
}

pub(crate) fn redirect_config_name<'s>(
    redirect: Option<&'s dyn ResolvedProjectReference<'_>>,
) -> &'s str {
    match redirect {
        None => "",
        Some(redirect) => redirect.config_name(),
    }
}

impl<'db> Deref for DefaultResolver<'db, '_> {
    type Target = ResolutionData<'db>;
    fn deref(&self) -> &ResolutionData<'db> {
        &self.resolution_data
    }
}
