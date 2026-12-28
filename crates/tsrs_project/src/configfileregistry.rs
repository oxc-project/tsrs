use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_core::P;
use tsrs_core::collections::Set;
use tsrs_core::tspath::{self, Path};
use tsrs_tsoptions::ParsedCommandLine;
use tsrs_vfs::vfsmatch;

use crate::client::{ContentMapperSelector, content_mapper_extension_pattern};

use crate::dirty::{Cloneable, SharedMap};
use crate::project::{ID, PendingReload};
use crate::watch::{ALL_WATCH_KINDS, PatternsAndIgnored, WatchedFiles, new_watched_files};

#[derive(Clone, Default)]
pub struct ConfigFileRegistry<'db> {
    // configs is a map of config file paths to their entries.
    pub(crate) configs: SharedMap<Path, ConfigFileEntry<'db>>,
    // configFileNames is a map of open file paths to information
    // about their ancestor config file names. It is only used as
    // a cache during
    pub(crate) config_file_names: SharedMap<Path, ConfigFileNames>,
    // customConfigFileName is the custom config file name preference that was
    // used when building this registry's configFileNames cache.
    pub(crate) custom_config_file_name: String,
    pub(crate) all_configured_content_mappers: Option<Arc<ConfiguredContentMappers>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfiguredContentMappers {
    pub(crate) extensions: Vec<String>,
    pub selectors: Vec<ContentMapperSelector>,
}

// configfileregistry.go:35
pub fn content_mapper_selector_pattern(include: &str, extension: &str) -> Option<String> {
    let mut pattern = tspath::normalize_slashes(include);
    if vfsmatch::is_implicit_glob(&tspath::get_base_file_name(&pattern)) {
        pattern = tspath::combine_paths(&pattern, &["**/*"]);
    }
    pattern = pattern.replace(['[', ']', '{', '}'], "?");
    let lower_pattern = tsrs_core::stringutil::go_strings_to_lower(&pattern);
    let lower_extension = tsrs_core::stringutil::go_strings_to_lower(extension);
    if lower_pattern.ends_with(&lower_extension) {
        return Some(pattern);
    }
    if !pattern.contains(['*', '?']) {
        return None;
    }
    if pattern.ends_with('*') {
        // Append only after a literal prefix and one terminal wildcard.
        // Broader selectors are safe because the server rechecks claims.
        let last = tspath::get_base_file_name(&pattern);
        if !last[..last.len() - 1].contains(['.', '*', '?']) {
            return Some(pattern + extension);
        }
    }
    Some(pattern)
}

// configfileregistry.go:60
fn content_mapper_selector(base: &str, pattern: &str, extension: &str) -> ContentMapperSelector {
    let mut base = base.to_string();
    let mut pattern = pattern;
    let prefix = pattern.find(['*', '?']).map_or(pattern, |wildcard| &pattern[..wildcard]);
    let base_length = tspath::get_root_length(pattern).max(prefix.rfind('/').unwrap_or(0));
    if base_length > 0 {
        base = tspath::get_normalized_absolute_path(&pattern[..base_length], &base);
        pattern = pattern[base_length..].strip_prefix('/').unwrap_or(&pattern[base_length..]);
    }
    ContentMapperSelector { base, pattern: pattern.to_string(), extension: extension.to_string() }
}

// configfileregistry.go:73
pub fn collect_configured_content_mappers<'db>(
    command_lines: &[P<'db, ParsedCommandLine<'db>>],
) -> Arc<ConfiguredContentMappers> {
    let mut seen_extensions: Set<String> = Set::default();
    let mut extensions: Vec<String> = Vec::new();
    let mut selectors: Vec<ContentMapperSelector> = Vec::new();
    for command_line in command_lines {
        for mapper in command_line.content_mappers() {
            extensions.extend(
                mapper
                    .definition
                    .extensions
                    .iter()
                    .filter(|extension| seen_extensions.add_if_absent((*extension).clone()))
                    .cloned(),
            );
            for include in mapper.definition.include.iter().flatten() {
                let include = tspath::get_normalized_absolute_path(
                    include,
                    command_line.get_current_directory(),
                );
                for extension in &mapper.definition.extensions {
                    if let Some(pattern) = content_mapper_selector_pattern(&include, extension) {
                        selectors.push(content_mapper_selector(
                            command_line.get_current_directory(),
                            &pattern,
                            extension,
                        ));
                    }
                }
            }

            if mapper.definition.include.is_none() {
                selectors.extend(mapper.definition.extensions.iter().map(|extension| {
                    ContentMapperSelector {
                        pattern: content_mapper_extension_pattern(extension),
                        extension: extension.clone(),
                        ..Default::default()
                    }
                }));
            }
        }
    }
    extensions.sort();
    selectors.sort();
    Arc::new(ConfiguredContentMappers { extensions, selectors })
}

impl<'db> ConfigFileRegistry<'db> {
    // configfileregistry.go:48
    pub(crate) fn content_mappers(&self) -> Arc<ConfiguredContentMappers> {
        if let Some(mappers) = &self.all_configured_content_mappers {
            return Arc::clone(mappers);
        }
        let command_lines: Vec<P<'db, ParsedCommandLine<'db>>> =
            self.configs.values().filter_map(|entry| entry.command_line).collect();
        collect_configured_content_mappers(&command_lines)
    }
}

#[derive(Clone)]
pub struct ConfigFileEntry<'db> {
    pub(crate) file_name: String,
    pub(crate) pending_reload: PendingReload,
    pub(crate) command_line: Option<P<'db, ParsedCommandLine<'db>>>,
    // retainingProjects is the set of projects that have called acquireConfig
    // without releasing it. A config file entry may be acquired by a project
    // either because it is the config for that project or because it is the
    // config for a referenced project.
    pub(crate) retaining_projects: Option<FxHashSet<ID>>,
    // retainingOpenFiles is the set of open files that caused this config to
    // load during project collection building. This config file may or may not
    // end up being the config for the default project for these files, but
    // determining the default project loaded this config as a candidate, so
    // subsequent calls to `projectCollectionBuilder.findDefaultConfiguredProject`
    // will use this config as part of the search, so it must be retained.
    pub(crate) retaining_open_files: Option<FxHashSet<Path>>,
    // retainingConfigs is the set of config files that extend this one. This
    // provides a cheap reverse mapping for a project config's
    // `commandLine.ExtendedSourceFiles()` that can be used to notify the
    // extending projects when this config changes. An extended config file may
    // or may not also be used directly by a project, so it's possible that
    // when this is set, no other fields will be used.
    pub(crate) retaining_configs: Option<FxHashSet<Path>>,
    // rootFilesWatch is a watch for the root files of this config file.
    pub(crate) root_files_watch: Option<Arc<WatchedFiles<PatternsAndIgnored>>>,
}

// configfileregistry.go:88
pub(crate) fn new_config_file_entry<'db>(
    has_relative_pattern_capability: bool,
    file_name: &str,
) -> ConfigFileEntry<'db> {
    ConfigFileEntry {
        file_name: file_name.to_string(),
        pending_reload: PendingReload::Full,
        command_line: None,
        retaining_projects: None,
        retaining_open_files: None,
        retaining_configs: None,
        root_files_watch: Some(new_watched_files(
            format!("root files for {file_name}"),
            ALL_WATCH_KINDS,
            has_relative_pattern_capability,
            Arc::new(|input: &PatternsAndIgnored| input.clone()),
        )),
    }
}

// configfileregistry.go:101
pub(crate) fn new_extended_config_file_entry<'db>(
    file_name: &str,
    extending_config_path: Path,
) -> ConfigFileEntry<'db> {
    let mut retaining_configs = FxHashSet::default();
    retaining_configs.insert(extending_config_path);
    ConfigFileEntry {
        file_name: file_name.to_string(),
        pending_reload: PendingReload::Full,
        command_line: None,
        retaining_projects: None,
        retaining_open_files: None,
        retaining_configs: Some(retaining_configs),
        root_files_watch: None,
    }
}

impl<'db> Cloneable for ConfigFileEntry<'db> {
    // configfileregistry.go:109
    fn clone_value(&self) -> ConfigFileEntry<'db> {
        ConfigFileEntry {
            file_name: self.file_name.clone(),
            pending_reload: self.pending_reload,
            command_line: self.command_line,
            // !!! eagerly cloning these maps makes everything more convenient,
            // but it could be avoided if needed.
            retaining_projects: self.retaining_projects.clone(),
            retaining_open_files: self.retaining_open_files.clone(),
            retaining_configs: self.retaining_configs.clone(),
            root_files_watch: self.root_files_watch.clone(),
        }
    }
}

impl<'db> ConfigFileRegistry<'db> {
    // configfileregistry.go:123
    pub fn get_config(&self, path: &Path) -> Option<P<'db, ParsedCommandLine<'db>>> {
        self.configs.get(path)?.command_line
    }

    // configfileregistry.go:130
    pub(crate) fn is_tracked(&self, path: &Path) -> bool {
        self.configs.contains_key(path)
    }

    // configfileregistry.go:135
    pub(crate) fn get_config_file_name(&self, path: &Path) -> String {
        match self.config_file_names.get(path) {
            Some(entry) => entry.nearest_config_file_name.clone(),
            None => String::new(),
        }
    }

    // configfileregistry.go:142
    pub(crate) fn get_ancestor_config_file_name(
        &self,
        path: &Path,
        higher_than_config: &str,
    ) -> String {
        match self.config_file_names.get(path) {
            Some(entry) => entry
                .ancestors
                .as_ref()
                .and_then(|a| a.get(higher_than_config).cloned())
                .unwrap_or_default(),
            None => String::new(),
        }
    }

    // configfileregistry.go:150
    // clone creates a shallow copy of the configFileRegistry.
    pub(crate) fn clone_registry(&self) -> ConfigFileRegistry<'db> {
        ConfigFileRegistry {
            configs: Arc::new((*self.configs).clone()),
            config_file_names: Arc::new((*self.config_file_names).clone()),
            custom_config_file_name: self.custom_config_file_name.clone(),
            all_configured_content_mappers: self.all_configured_content_mappers.clone(),
        }
    }
}

// For testing
pub struct TestConfigEntry {
    pub file_name: String,
    pub retaining_projects: Vec<ID>,
    pub retaining_open_files: Vec<Path>,
    pub retaining_configs: Vec<Path>,
}

fn test_config_entry(entry: &ConfigFileEntry<'_>) -> TestConfigEntry {
    TestConfigEntry {
        file_name: entry.file_name.clone(),
        retaining_projects: entry.retaining_projects.iter().flatten().cloned().collect(),
        retaining_open_files: entry.retaining_open_files.iter().flatten().cloned().collect(),
        retaining_configs: entry.retaining_configs.iter().flatten().cloned().collect(),
    }
}

impl ConfigFileRegistry<'_> {
    // configfileregistry.go:168
    // For testing
    pub fn for_each_test_config_entry(&self, mut cb: impl FnMut(&Path, &TestConfigEntry)) {
        #[expect(
            clippy::iter_over_hash_type,
            reason = "test-only; the caller adds rows to a table it sorts; Go ranges the map too"
        )]
        for (path, entry) in self.configs.iter() {
            cb(path, &test_config_entry(entry));
        }
    }

    // configfileregistry.go:182
    // For testing

    // configfileregistry.go:202
    // For testing
    pub fn for_each_test_config_file_names_entry(
        &self,
        mut cb: impl FnMut(&Path, &TestConfigFileNamesEntry),
    ) {
        #[expect(
            clippy::iter_over_hash_type,
            reason = "test-only; the caller adds rows to a table it sorts; Go ranges the map too"
        )]
        for (path, entry) in self.config_file_names.iter() {
            cb(
                path,
                &TestConfigFileNamesEntry {
                    nearest_config_file_name: entry.nearest_config_file_name.clone(),
                    ancestors: entry.ancestors.clone(),
                },
            );
        }
    }

    // configfileregistry.go:214
    // For testing
}

pub struct TestConfigFileNamesEntry {
    pub nearest_config_file_name: String,
    pub ancestors: Option<FxHashMap<String, String>>,
}

#[derive(Clone, Default)]
pub struct ConfigFileNames {
    // nearestConfigFileName is the file name of the nearest ancestor config file.
    pub(crate) nearest_config_file_name: String,
    // ancestors is a map from one ancestor config file path to the next.
    // For example, if `/a`, `/a/b`, and `/a/b/c` all contain config files,
    // the fully loaded map will look like:
    //      {
    //          "/a/b/c/tsconfig.json": "/a/b/tsconfig.json",
    //          "/a/b/tsconfig.json": "/a/tsconfig.json"
    //      }
    pub(crate) ancestors: Option<FxHashMap<String, String>>,
}

impl Cloneable for ConfigFileNames {
    // configfileregistry.go:239
    fn clone_value(&self) -> ConfigFileNames {
        ConfigFileNames {
            nearest_config_file_name: self.nearest_config_file_name.clone(),
            ancestors: self.ancestors.clone(),
        }
    }
}
