//! Resolution through the Yarn Plug'n'Play manifest (Go `internal/pnp/pnpapi.go`).
//!
//! The manifest maps every package in the dependency tree to a location inside the project, so
//! resolution is a lookup instead of a walk up `node_modules` directories.

use std::sync::Arc;

use tsrs_core::compileroptions::CompilerOptions;
use tsrs_core::node_core_modules;
use tsrs_core::tspath::{self, ComparePathsOptions};
use tsrs_vfs::FS;

use crate::manifestparser::{parse_manifest_from_path, Locator, PackageDependency, PackageInfo, PnpManifestData};
use crate::messages;

pub struct PnpApi {
    fs: Arc<dyn FS>,
    url: String,
    manifest: Option<PnpManifestData>,
}

/// A resolution failure: the message Yarn's own loader would raise, with its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PnpError {
    pub message: messages::PnpMessage,
    pub args: Vec<String>,
}

impl PnpError {
    fn new(message: messages::PnpMessage, args: Vec<String>) -> Self {
        Self { message, args }
    }
}

fn is_node_js_builtin(name: &str) -> bool {
    node_core_modules().contains(name)
}

fn is_dependency_tree_root(manifest: &PnpManifestData, locator: &Locator) -> bool {
    manifest.dependency_tree_roots.contains(locator)
}

fn via_suffix(specifier: &str, ident: &str) -> String {
    if ident == specifier { String::new() } else { format!("{ident} (via \"{specifier}\")") }
}

/// The reference implementation stubs this out as well: it needs Yarn's own peer-dependency walk
/// (<https://github.com/yarnpkg/berry/blob/master/packages/yarnpkg-pnp/sources/loader/makeApi.ts#L458>).
fn find_broken_peer_dependencies(_specifier: &str, _parent: &Locator) -> Vec<Locator> {
    Vec::new()
}

fn compare_paths_options() -> ComparePathsOptions {
    ComparePathsOptions { use_case_sensitive_file_names: true, current_directory: String::new() }
}

impl PnpApi {
    pub fn new(fs: Arc<dyn FS>, url: &str) -> Self {
        Self { fs, url: url.to_string(), manifest: None }
    }

    pub fn from_manifest(manifest: PnpManifestData, fs: Arc<dyn FS>, url: &str) -> Self {
        Self { fs, url: url.to_string(), manifest: Some(manifest) }
    }

    fn manifest(&self) -> &PnpManifestData {
        self.manifest.as_ref().expect("the PnP API has no manifest")
    }

    pub fn get_manifest_path(&self) -> String {
        match &self.manifest {
            None => String::new(),
            Some(manifest) => tspath::combine_paths(&manifest.dir_path, &[manifest.file_name]),
        }
    }

    /// Watch both paths so switching between an inline and a split install also refreshes it.
    pub fn manifest_paths(&self) -> [String; 2] {
        let dir = &self.manifest().dir_path;
        [".pnp.cjs", ".pnp.data.json"].map(|name| tspath::combine_paths(dir, &[name]))
    }

    /// Re-reads the manifest, from the manifest's own directory when it is already known and from
    /// the closest manifest above the URL otherwise, and returns the API serving it. Go's
    /// `RefreshManifest` returns the new API and updates the receiver at the same time.
    pub fn refreshed(&self) -> Result<PnpApi, String> {
        let manifest = match &self.manifest {
            Some(current) => parse_manifest_from_path(self.fs.as_ref(), &current.dir_path)?,
            None => self.find_closest_pnp_manifest()?,
        };
        Ok(PnpApi {
            fs: Arc::clone(&self.fs),
            url: self.url.clone(),
            manifest: Some(manifest),
        })
    }

    /// `refreshed`, updating the receiver in place. The manifest the receiver served is kept when
    /// the new one cannot be read.
    pub fn refresh_manifest(&mut self) -> Result<(), String> {
        let refreshed = self.refreshed()?;
        self.manifest = refreshed.manifest;
        Ok(())
    }

    /// Resolves a bare specifier the way Yarn's loader would. `Ok` with an empty path means `PnP`
    /// does not resolve the specifier, which is also how a path the manifest ignores is reported.
    pub fn resolve_to_unqualified(
        &self,
        specifier: &str,
        parent_path: &str,
    ) -> Result<String, PnpError> {
        let manifest = self.manifest();
        let (ident, module_path) = self.parse_bare_identifier(specifier)?;

        // Return empty string if the parent path is ignored
        if self.is_path_ignored(parent_path) {
            return Ok(String::new());
        }

        let parent_locator = match self.find_locator(parent_path) {
            Ok(Some(locator)) => locator,
            // Skipping resolution
            Ok(None) => return Ok(String::new()),
            Err(err) => return Err(err),
        };

        let Some(parent_pkg) = self.get_package(&parent_locator) else {
            return Ok(String::new());
        };
        let mut reference_or_alias: Option<PackageDependency> = None;
        for dependency in &parent_pkg.package_dependencies {
            if dependency.ident == ident {
                reference_or_alias = Some(PackageDependency {
                    ident: dependency.ident.clone(),
                    reference: dependency.reference.clone(),
                    alias_name: dependency.alias_name.clone(),
                });
                break;
            }
        }

        // If not found, try fallback if enabled
        if reference_or_alias.is_none() && manifest.enable_top_level_fallback {
            let excluded = manifest
                .fallback_exclusion_map
                .get(&parent_locator.name)
                .is_some_and(|exclusion| exclusion.entries.contains(&parent_locator.reference));
            if !excluded {
                reference_or_alias = self.resolve_via_fallback(&ident);
            }
        }

        let Some(reference_or_alias) = reference_or_alias else {
            if is_node_js_builtin(specifier) {
                if is_dependency_tree_root(manifest, &parent_locator) {
                    return Err(PnpError::new(
                        messages::APPLICATION_ACCESSED_NODE_BUILTIN,
                        vec![
                            ident.clone(),
                            ident.clone(),
                            via_suffix(specifier, &ident),
                            parent_path.to_string(),
                        ],
                    ));
                }
                return Err(PnpError::new(
                    messages::X_ACCESSED_NODE_BUILTIN,
                    vec![
                        parent_locator.name.clone(),
                        ident.clone(),
                        ident.clone(),
                        parent_locator.name.clone(),
                        ident.clone(),
                        via_suffix(specifier, &ident),
                        parent_path.to_string(),
                    ],
                ));
            }

            if is_dependency_tree_root(manifest, &parent_locator) {
                return Err(PnpError::new(
                    messages::APPLICATION_ACCESSED_UNDECLARED_PACKAGE,
                    vec![
                        ident.clone(),
                        ident.clone(),
                        via_suffix(specifier, &ident),
                        parent_path.to_string(),
                    ],
                ));
            }

            let broken_ancestors = find_broken_peer_dependencies(specifier, &parent_locator);
            let mut all_broken_are_roots = !broken_ancestors.is_empty();
            if all_broken_are_roots {
                for broken_ancestor in &broken_ancestors {
                    if !is_dependency_tree_root(manifest, broken_ancestor) {
                        all_broken_are_roots = false;
                        break;
                    }
                }
            }

            if !broken_ancestors.is_empty() && all_broken_are_roots {
                return Err(PnpError::new(
                    messages::APPLICATION_ACCESSED_UNSATISFIED_PEER_DEPENDENCY,
                    vec![ident.clone(), ident, parent_path.to_string()],
                ));
            }
            return Err(PnpError::new(
                messages::X_ACCESSED_UNPROVIDED_PEER_DEPENDENCY,
                vec![
                    parent_locator.name.clone(),
                    ident.clone(),
                    ident,
                    parent_path.to_string(),
                ],
            ));
        };

        let dependency_locator = reference_or_alias.locator();
        let Some(dependency_pkg) = self.get_package(&dependency_locator) else {
            return Ok(String::new());
        };

        let mut resolved_path =
            tspath::resolve_path(&manifest.dir_path, &[&dependency_pkg.package_location]);
        if !module_path.is_empty() {
            // ParseBareIdentifier returns modulePath with a leading slash. Keep it
            // relative to the package location instead of letting ResolvePath treat
            // it as an absolute path.
            resolved_path = tspath::resolve_path(&resolved_path, &[&format!(".{module_path}")]);
        }
        Ok(tspath::remove_trailing_directory_separator(&resolved_path).to_string())
    }

    pub(crate) fn find_closest_pnp_manifest(&self) -> Result<PnpManifestData, String> {
        let directory = crate::pnp::manifest_directory(self.fs.as_ref(), &self.url)
            .ok_or("no PnP manifest found")?;
        parse_manifest_from_path(self.fs.as_ref(), &directory)
    }

    pub fn get_package(&self, locator: &Locator) -> Option<&PackageInfo> {
        self.manifest()
            .package_registry_map
            .get(&locator.name)
            .and_then(|references| references.get(&locator.reference))
            .map(Arc::as_ref)
    }

    /// Whether the manifest's ignorePatternData covers the path, i.e. the path is not managed by `PnP`
    /// and resolves through the classic algorithm.
    pub fn is_path_ignored(&self, path: &str) -> bool {
        let Some(manifest) = self.manifest.as_ref() else { return false };
        let Some(ignore_pattern) = manifest.ignore_pattern_data.as_ref() else { return false };
        if path.is_empty() {
            return false;
        }

        let relative_path = tspath::get_relative_path_from_directory(
            &manifest.dir_path,
            path,
            &compare_paths_options(),
        );
        ignore_pattern.find(&relative_path).is_some()
    }

    /// Files outside this installation (for example a referenced `node_modules` project)
    /// use normal lookup. A Yarn cache outside the workspace is still in the registry.
    pub fn manages(&self, path: &str) -> bool {
        matches!(self.find_locator(path), Ok(Some(_)))
    }

    /// The innermost package that owns the path, or `Ok(None)` for a path `PnP` does not manage.
    pub fn find_locator(&self, parent_path: &str) -> Result<Option<Locator>, PnpError> {
        if parent_path.is_empty() {
            return Ok(None);
        }

        if self.is_path_ignored(parent_path) {
            return Ok(None);
        }

        let manifest = self.manifest();
        let relative_path = tspath::get_relative_path_from_directory(
            &manifest.dir_path,
            parent_path,
            &compare_paths_options(),
        );
        let relative_path_with_dot = if relative_path == ".." || relative_path.starts_with("../")
            || tspath::is_rooted_disk_path(&relative_path)
        {
            relative_path.clone()
        } else {
            format!("./{relative_path}")
        };

        // Go down the trie, looking for the latest defined packageInfo that matches the path
        let mut best_length = 0usize;
        let mut best_locator: Option<Locator> = None;
        let mut current_trie = &manifest.package_registry_trie;
        for (index, segment) in relative_path_with_dot.split('/').enumerate() {
            let Some(children) = current_trie.children_path_segments.get(segment) else {
                break;
            };
            current_trie = children;

            if let Some(package_data) = &current_trie.package_data
                && !package_data.info.discard_from_lookup
                && index >= best_length
            {
                best_length = index;
                best_locator = Some(Locator {
                    name: package_data.ident.clone(),
                    reference: package_data.reference.clone(),
                });
            }
        }

        match best_locator {
            Some(locator) => Ok(Some(locator)),
            None => Err(PnpError::new(
                messages::NO_PACKAGE_FOUND_FOR_PATH,
                vec![relative_path],
            )),
        }
    }

    pub fn resolve_via_fallback(&self, name: &str) -> Option<PackageDependency> {
        let top_level_pkg =
            self.get_package(&Locator { name: String::new(), reference: String::new() });

        if let Some(top_level_pkg) = top_level_pkg {
            for dependency in &top_level_pkg.package_dependencies {
                if dependency.ident == name {
                    return Some(clone_dependency(dependency));
                }
            }
        }

        for dependency in &self.manifest().fallback_pool {
            if dependency.ident == name {
                return Some(clone_dependency(dependency));
            }
        }

        None
    }

    #[expect(
        clippy::unused_self,
        reason = "Go's method on PnpApi; parsing reads no receiver state."
    )]
    pub fn parse_bare_identifier(&self, specifier: &str) -> Result<(String, String), PnpError> {
        if specifier.is_empty() {
            return Err(PnpError::new(
                messages::EMPTY_SPECIFIER,
                vec![specifier.to_string()],
            ));
        }

        let ident = if specifier.starts_with('@') {
            let Some(first_slash) = specifier.find('/') else {
                return Err(PnpError::new(
                    messages::INVALID_SPECIFIER,
                    vec![specifier.to_string()],
                ));
            };

            match specifier[first_slash + 1..].find('/') {
                None => specifier.to_string(),
                Some(second_slash) => specifier[..first_slash + 1 + second_slash].to_string(),
            }
        } else {
            match specifier.find('/') {
                None => specifier.to_string(),
                Some(first_slash) => specifier[..first_slash].to_string(),
            }
        };

        let module_path = specifier[ident.len()..].to_string();

        Ok((ident, module_path))
    }

    /// The `@types` packages the package owning `current_directory` depends on.
    pub fn get_pnp_type_roots(&self, current_directory: &str) -> Vec<String> {
        if self.manifest.is_none() {
            return Vec::new();
        }
        let manifest = self.manifest();

        let current_directory = tspath::normalize_path(current_directory);

        let Ok(Some(current_package)) = self.find_locator(&current_directory) else {
            return Vec::new();
        };
        let Some(package) = self.get_package(&current_package) else {
            return Vec::new();
        };

        let mut type_roots = Vec::new();
        for dependency in &package.package_dependencies {
            if dependency.ident.starts_with("@types/") && !dependency.reference.is_empty() {
                let dependency_locator = dependency.locator();
                let Some(package_info) = self.get_package(&dependency_locator) else {
                    continue;
                };
                type_roots.push(tspath::get_directory_path(&tspath::resolve_path(
                    &manifest.dir_path,
                    &[&package_info.package_location],
                )));
            }
        }

        type_roots
    }

    /// Whether `to_file_name` is a package `from_file_name` declares as a dependency.
    pub fn is_importable(&self, from_file_name: &str, to_file_name: &str) -> bool {
        let (Ok(from_locator), Ok(to_locator)) =
            (self.find_locator(from_file_name), self.find_locator(to_file_name))
        else {
            return false;
        };

        let (Some(from_locator), Some(to_locator)) = (from_locator, to_locator) else {
            return false;
        };

        let Some(from_info) = self.get_package(&from_locator) else {
            return false;
        };
        for dependency in &from_info.package_dependencies {
            if dependency.reference == to_locator.reference {
                if dependency.is_alias() && dependency.alias_name == to_locator.name {
                    return true;
                }

                if dependency.ident == to_locator.name {
                    return true;
                }
            }
        }

        false
    }

    pub fn get_package_location_absolute_path(&self, package_info: Option<&PackageInfo>) -> String {
        let Some(package_info) = package_info else {
            return String::new();
        };

        let manifest = self.manifest();
        tspath::remove_trailing_directory_separator(&tspath::resolve_path(
            &manifest.dir_path,
            &[&package_info.package_location],
        ))
        .to_string()
    }

    /// Checks if toFileName is in a module defined in the dependencies of fromFileName
    pub fn is_in_pnp_module(&self, to_file_name: &str, from_file_name: &str) -> bool {
        let (Ok(from_locator), Ok(to_locator)) =
            (self.find_locator(from_file_name), self.find_locator(to_file_name))
        else {
            return false;
        };

        let (Some(from_locator), Some(to_locator)) = (from_locator, to_locator) else {
            return false;
        };

        if from_locator.name != to_locator.name
            && let Some(from_info) = self.get_package(&from_locator)
        {
            for dependency in &from_info.package_dependencies {
                if dependency.ident == to_locator.name {
                    return true;
                }

                if dependency.is_alias() && dependency.alias_name == to_locator.name {
                    return true;
                }
            }
        }
        false
    }

    /// Appends the `PnP` type roots to the ones the `node_modules` layout provides.
    pub fn append_pnp_type_roots(
        &self,
        nm_types: &[String],
        current_directory: &str,
        compiler_options: &CompilerOptions,
        nm_from_config: bool,
    ) -> (Vec<String>, bool) {
        let base_dir = compiler_options.get_base_dir_from_options(current_directory);
        let pnp_types = self.get_pnp_type_roots(&base_dir);

        if !nm_types.is_empty() {
            let types = nm_types.iter().chain(pnp_types.iter()).cloned().collect();
            return (types, nm_from_config);
        }

        if !pnp_types.is_empty() {
            return (pnp_types, false);
        }

        (Vec::new(), false)
    }
}

fn clone_dependency(dependency: &PackageDependency) -> PackageDependency {
    PackageDependency {
        ident: dependency.ident.clone(),
        reference: dependency.reference.clone(),
        alias_name: dependency.alias_name.clone(),
    }
}
