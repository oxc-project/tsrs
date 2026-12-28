use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_core::collections::SyncMap;
use tsrs_core::tspath::{self, Path};
use tsrs_core::{CompilerOptions, P};
use tsrs_module::{self as module, ResolutionHost, ResolvedProjectReference};
use tsrs_tsoptions::{ParsedCommandLine, SourceOutputAndProjectReference};
use tsrs_vfs::FS;

use crate::host::CompilerHost;
use crate::projectreferencedtsfakinghost::new_project_reference_dts_faking_host;

pub struct ProjectReferenceFileMapper<'db> {
    pub(crate) config: P<'db, ParsedCommandLine<'db>>,
    pub(crate) use_source_of_project_reference: bool,
    pub(crate) dts_directories: FxHashSet<Path>,

    pub(crate) config_to_project_reference: FxHashMap<Path, Option<P<'db, ParsedCommandLine<'db>>>>, // All the resolved references needed
    pub(crate) references_in_config_file: FxHashMap<Path, Vec<Path>>, // Map of config file to its references
    pub(crate) source_to_project_reference:
        FxHashMap<Path, P<'db, SourceOutputAndProjectReference<'db>>>,
    pub(crate) output_dts_to_project_reference:
        FxHashMap<Path, P<'db, SourceOutputAndProjectReference<'db>>>,

    // Store all the realpath from dts in node_modules to source file from project reference needed during parsing so it can be used later
    realpath_dts_to_source: SyncMap<Path, Option<P<'db, SourceOutputAndProjectReference<'db>>>>,
}

// Keep the host alongside the mapper. The dts-faking host holds an Arc to the
// mapper, so caching that host inside the mapper would create a cycle.
pub(crate) struct ProjectReferenceFileMapperBuilder<'db> {
    pub(crate) mapper: Arc<ProjectReferenceFileMapper<'db>>,
    pub(crate) host: Arc<dyn ResolutionHost<'db> + 'db>,
}

struct CompilerResolutionHost<'db> {
    host: Arc<dyn CompilerHost<'db> + 'db>,
    // A callback request may keep its resolver after a build ends. Its resolution records
    // live in these regions, which own neither the resolver nor its host.
    _regions: Option<Arc<crate::ProgramRegions>>,
    _build_region: Option<tsrs_core::arena::Region>,
    _config_regions: Option<Arc<[tsrs_core::arena::Region]>>,
}

impl<'db> ResolutionHost<'db> for CompilerResolutionHost<'db> {
    fn fs(&self) -> &dyn FS {
        self.host.fs()
    }

    fn get_current_directory(&self) -> &str {
        self.host.get_current_directory()
    }
}

pub fn resolution_host_for<'db>(
    host: Arc<dyn CompilerHost<'db> + 'db>,
) -> Arc<dyn ResolutionHost<'db> + 'db> {
    loader_resolution_host(host, None)
}

pub(crate) fn loader_resolution_host<'db>(
    host: Arc<dyn CompilerHost<'db> + 'db>,
    opts: Option<&crate::program::ProgramConfig<'db>>,
) -> Arc<dyn ResolutionHost<'db> + 'db> {
    // A resolver may share compiler options allocated before the build.
    // Without explicit loader regions its own records use the caller's target.
    let regions = opts.and_then(|opts| opts.regions.clone());
    let build_region =
        if opts.is_some() && regions.is_none() { tsrs_core::arena::current_region() } else { None };
    Arc::new(CompilerResolutionHost {
        host,
        _regions: regions,
        _build_region: build_region,
        _config_regions: opts.and_then(|opts| opts.config_regions.clone()),
    })
}

pub(crate) fn as_resolved_project_reference<'db, 's>(
    config: &'s ParsedCommandLine<'db>,
) -> &'s dyn ResolvedProjectReference<'db> {
    config
}

impl<'db> ProjectReferenceFileMapper<'db> {
    pub fn new(
        config: P<'db, ParsedCommandLine<'db>>,
        use_source_of_project_reference: bool,
    ) -> ProjectReferenceFileMapper<'db> {
        ProjectReferenceFileMapper {
            config,
            use_source_of_project_reference,
            dts_directories: FxHashSet::default(),
            config_to_project_reference: FxHashMap::default(),
            references_in_config_file: FxHashMap::default(),
            source_to_project_reference: FxHashMap::default(),
            output_dts_to_project_reference: FxHashMap::default(),
            realpath_dts_to_source: SyncMap::default(),
        }
    }

    // projectreferencefilemapper.go:30
    pub(crate) fn needs_dts_host(&self) -> bool {
        self.use_source_of_project_reference && !self.output_dts_to_project_reference.is_empty()
    }

    // projectreferencefilemapper.go:37
    pub(crate) fn root_config_path(&self) -> Path {
        match self.config.config_file {
            None => Path::new(""),
            Some(config_file) => config_file.source_file.path().clone(),
        }
    }

    // projectreferencefilemapper.go:44
    pub(crate) fn get_parse_file_redirect(&self, _file_name: &str, path: &Path) -> String {
        if self.use_source_of_project_reference {
            // Map to source file from project reference
            let mut source = self.get_project_reference_from_output_dts(path);
            if source.is_none() {
                source = self.realpath_dts_to_source.load(path).flatten();
            }
            if let Some(source) = source {
                return source.source.clone();
            }
        } else {
            // Map to dts file from project reference
            if let Some(output) = self.get_project_reference_from_source(path)
                && !output.output_dts.is_empty()
            {
                return output.output_dts.clone();
            }
        }
        String::new()
    }

    // projectreferencefilemapper.go:64
    pub(crate) fn get_resolved_project_references(
        &self,
    ) -> Vec<Option<P<'db, ParsedCommandLine<'db>>>> {
        let mut result = Vec::new();
        if let Some(refs) = self.references_in_config_file.get(&self.root_config_path()) {
            result.reserve(refs.len());
            result.extend(
                refs.iter().map(|ref_path| {
                    self.config_to_project_reference.get(ref_path).copied().flatten()
                }),
            );
        }
        result
    }

    pub(crate) fn content_mapped_sources(&self) -> Option<Arc<module::MappedProjectSources>> {
        let mut mapped = module::MappedProjectSources::default();
        self.range_resolved_project_reference(|_, config, _, _| {
            let Some(config) = config else {
                return true;
            };
            let extensions = config.content_mapper_extensions();
            if extensions.is_empty() {
                return true;
            }
            mapped.extensions.extend(extensions);
            if let Some(sources) = config.source_to_project_reference() {
                #[expect(
                    clippy::iter_over_hash_type,
                    reason = "only builds a set for path membership checks"
                )]
                for (path, reference) in sources {
                    if config.get_content_mapper_for_file_name(&reference.source).is_some() {
                        mapped.sources.insert(path.clone());
                    }
                }
            }
            true
        });
        (!mapped.extensions.is_empty()).then(|| Arc::new(mapped))
    }

    pub(crate) fn get_content_mapper_config_for_source(
        &self,
        path: &str,
    ) -> &P<'db, ParsedCommandLine<'db>> {
        self.source_to_project_reference
            .get(path)
            .map_or(&self.config, |reference| &reference.resolved)
    }

    // projectreferencefilemapper.go:77
    pub(crate) fn get_project_reference_from_source(
        &self,
        path: &Path,
    ) -> Option<P<'db, SourceOutputAndProjectReference<'db>>> {
        self.source_to_project_reference.get(path).copied()
    }

    // projectreferencefilemapper.go:81
    pub(crate) fn get_project_reference_from_output_dts(
        &self,
        path: &Path,
    ) -> Option<P<'db, SourceOutputAndProjectReference<'db>>> {
        self.output_dts_to_project_reference.get(path).copied()
    }

    // projectreferencefilemapper.go:85
    pub(crate) fn is_source_from_project_reference(&self, path: &Path) -> bool {
        self.use_source_of_project_reference
            && self.get_project_reference_from_source(path).is_some()
    }

    // projectreferencefilemapper.go:89
    pub(crate) fn get_compiler_options_for_file(
        &self,
        file_name: &str,
        path: &Path,
    ) -> P<'db, CompilerOptions> {
        let redirect = self.get_redirect_parsed_command_line_for_resolution(file_name, path);
        module::get_compiler_options_with_redirect(
            self.config.compiler_options().unwrap(),
            redirect.as_deref().map(as_resolved_project_reference),
        )
    }

    // projectreferencefilemapper.go:94
    pub(crate) fn get_redirect_parsed_command_line_for_resolution(
        &self,
        _file_name: &str,
        path: &Path,
    ) -> Option<P<'db, ParsedCommandLine<'db>>> {
        self.redirect_reference(path).map(|reference| reference.resolved)
    }

    // projectreferencefilemapper.go:99
    fn get_redirect_for_resolution(
        &self,
        file_name: &str,
        path: &Path,
    ) -> (Option<P<'db, ParsedCommandLine<'db>>>, String) {
        match self.redirect_reference(path) {
            Some(reference) => (Some(reference.resolved), reference.source.clone()),
            None => (None, file_name.to_string()),
        }
    }

    // The reference `get_redirect_for_resolution` answers from, without building its file name string: the checker
    // asks for the compiler options of a file per import and per declaration (module format, emit syntax). A program
    // without references has empty source and output maps and never stores into `realpath_dts_to_source` (see
    // `projectReferenceFileMapperBuilder::has_no_references`), so it skips hashing the path and the shared map's lock.
    fn redirect_reference(
        &self,
        path: &Path,
    ) -> Option<P<'db, SourceOutputAndProjectReference<'db>>> {
        if self.config.resolved_project_reference_paths().is_empty() {
            return None;
        }
        // Check if outputdts of source file from project reference
        if let Some(output) = self.get_project_reference_from_source(path) {
            return Some(output);
        }

        // Source file from project reference
        if let Some(result_from_dts) = self.get_project_reference_from_output_dts(path) {
            return Some(result_from_dts);
        }

        self.realpath_dts_to_source.load(path).flatten()
    }

    // projectreferencefilemapper.go:124
    pub(crate) fn range_resolved_project_reference(
        &self,
        mut f: impl FnMut(
            &Path,
            Option<P<'db, ParsedCommandLine<'db>>>,
            P<'db, ParsedCommandLine<'db>>,
            usize,
        ) -> bool,
    ) -> bool {
        if self.config.project_references().is_empty() {
            return false;
        }
        let mut seen_ref: FxHashSet<Path> = FxHashSet::with_capacity_and_hasher(
            self.references_in_config_file.len(),
            rustc_hash::FxBuildHasher,
        );
        let root_config_path = self.root_config_path();
        seen_ref.insert(root_config_path.clone());
        let refs = self
            .references_in_config_file
            .get(&root_config_path)
            .map_or(&[] as &[Path], std::vec::Vec::as_slice);
        self.range_resolved_reference_worker(refs, &mut f, self.config, &mut seen_ref)
    }

    // projectreferencefilemapper.go:137
    fn range_resolved_reference_worker(
        &self,
        references: &[Path],
        f: &mut impl FnMut(
            &Path,
            Option<P<'db, ParsedCommandLine<'db>>>,
            P<'db, ParsedCommandLine<'db>>,
            usize,
        ) -> bool,
        parent: P<'db, ParsedCommandLine<'db>>,
        seen_ref: &mut FxHashSet<Path>,
    ) -> bool {
        if references.iter().enumerate().any(|(index, path)| {
            if !seen_ref.insert(path.clone()) {
                return false;
            }
            let config = self.config_to_project_reference.get(path).copied().flatten();
            if !f(path, config, parent, index) {
                return true;
            }
            let child_refs = self
                .references_in_config_file
                .get(path)
                .map_or(&[] as &[Path], std::vec::Vec::as_slice);
            // A reference that did not resolve has no references of its own (Go recurses with a nil parent over
            // an empty list).
            if let Some(config) = config
                && !self.range_resolved_reference_worker(child_refs, f, config, seen_ref)
            {
                return true;
            }

            false
        }) {
            return false;
        }
        true
    }

    // projectreferencefilemapper.go:159
    pub(crate) fn range_resolved_project_reference_in_child_config(
        &self,
        child_config: Option<P<'db, ParsedCommandLine<'db>>>,
        mut f: impl FnMut(
            &Path,
            Option<P<'db, ParsedCommandLine<'db>>>,
            P<'db, ParsedCommandLine<'db>>,
            usize,
        ) -> bool,
    ) -> bool {
        let Some(child_config) = child_config else {
            return false;
        };
        let Some(child_config_file) = child_config.config_file else {
            return false;
        };
        let mut seen_ref: FxHashSet<Path> = FxHashSet::with_capacity_and_hasher(
            self.references_in_config_file.len(),
            rustc_hash::FxBuildHasher,
        );
        seen_ref.insert(child_config_file.source_file.path().clone());
        let refs = self
            .references_in_config_file
            .get(child_config_file.source_file.path())
            .map_or(&[] as &[Path], std::vec::Vec::as_slice);
        self.range_resolved_reference_worker(refs, &mut f, self.config, &mut seen_ref)
    }
}

impl<'db> ProjectReferenceFileMapperBuilder<'db> {
    pub(crate) fn new(
        mapper: ProjectReferenceFileMapper<'db>,
        host: Arc<dyn ResolutionHost<'db> + 'db>,
    ) -> Self {
        let mapper = Arc::new(mapper);
        let host = if mapper.needs_dts_host() {
            new_project_reference_dts_faking_host(host, Arc::clone(&mapper))
        } else {
            host
        };
        Self { mapper, host }
    }

    // projectreferencefilemapper.go:174
    pub(crate) fn get_parse_file_redirect(&self, file_name: &str, path: &Path) -> String {
        if self.has_no_references() {
            return String::new();
        }
        if self.mapper.use_source_of_project_reference
            && self.mapper.get_project_reference_from_output_dts(path).is_none()
        {
            self.resolve_symlink(file_name, path);
        }
        self.mapper.get_parse_file_redirect(file_name, path)
    }

    // projectreferencefilemapper.go:181
    pub(crate) fn get_redirect_for_resolution(
        &self,
        file_name: &str,
        path: &Path,
    ) -> (Option<P<'db, ParsedCommandLine<'db>>>, String) {
        if self.has_no_references() {
            return (None, file_name.to_string());
        }
        if self.mapper.get_project_reference_from_source(path).is_none()
            && self.mapper.get_project_reference_from_output_dts(path).is_none()
        {
            self.resolve_symlink(file_name, path);
        }
        self.mapper.get_redirect_for_resolution(file_name, path)
    }

    // projectreferencefilemapper.go:188
    pub(crate) fn get_compiler_options_for_file(
        &self,
        file_name: &str,
        path: &Path,
    ) -> P<'db, CompilerOptions> {
        let (redirect, _) = self.get_redirect_for_resolution(file_name, path);
        module::get_compiler_options_with_redirect(
            self.mapper.config.compiler_options().unwrap(),
            redirect.as_deref().map(as_resolved_project_reference),
        )
    }

    // projectreferencefilemapper.go:193
    pub(crate) fn get_redirect_parsed_command_line_for_resolution(
        &self,
        file_name: &str,
        path: &Path,
    ) -> Option<P<'db, ParsedCommandLine<'db>>> {
        let (redirect, _) = self.get_redirect_for_resolution(file_name, path);
        redirect
    }

    // tsrs-only: a program without project references has empty source and output maps, and `resolve_symlink` stores
    // into `realpath_dts_to_source` only with references, so every redirect query misses. Answering that up front
    // skips hashing the file's path into three maps (one of them a shared, locked map) per file and per import.
    fn has_no_references(&self) -> bool {
        self.mapper.config.resolved_project_reference_paths().is_empty()
    }

    // projectreferencefilemapper.go:198
    fn resolve_symlink(&self, file_name: &str, path: &Path) {
        // If preserveSymlinks is true, module resolution wont jump the symlink
        // but the resolved real path may be the .d.ts from project reference
        // Note:: Currently we try the real path only if the
        // file is from node_modules to avoid having to run real path on all file paths
        if self.mapper.realpath_dts_to_source.load(path).is_some() {
            return;
        }
        if !self.mapper.config.resolved_project_reference_paths().is_empty()
            && self.mapper.config.compiler_options().unwrap().preserve_symlinks.is_true()
        {
            if file_name.contains("/node_modules/") {
                let real_declaration_path = tspath::to_path(
                    &self.host.fs().realpath(file_name),
                    self.host.get_current_directory(),
                    self.host.fs().use_case_sensitive_file_names(),
                );
                if real_declaration_path == *path {
                    self.mapper.realpath_dts_to_source.store(path.clone(), None);
                } else {
                    self.mapper.realpath_dts_to_source.store(
                        path.clone(),
                        self.mapper.get_project_reference_from_output_dts(&real_declaration_path),
                    );
                }
            } else {
                self.mapper.realpath_dts_to_source.store(path.clone(), None);
            }
        }
    }
}
