//! The Yarn Plug'n'Play manifest: how Yarn records the dependency tree it wrote in place of a
//! `node_modules` tree, and how it is read back (Go `internal/pnp/manifestparser.go`).

use std::sync::{Arc, LazyLock};

use regex::Regex;
use rustc_hash::FxHashMap;
use tsrs_core::json::{self, JsonMap, Value};
use tsrs_core::tspath;
use tsrs_vfs::FS;

/// Matches the head of the JavaScript string holding the serialized manifest.
static MANIFEST_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(const[ \r\n]+RAW_RUNTIME_STATE[ \r\n]*=[ \r\n]*|hydrateRuntimeState\(JSON\.parse\()'",
    )
    .expect("the PnP manifest pattern is a literal")
});

/// How Yarn links a package into the dependency tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkType {
    /// A `SOFT` link: a package reached through a symlink, such as a workspace.
    Soft,
    /// A `HARD` link: a package the project owns.
    Hard,
    /// The empty string Yarn writes when the field is absent, which is Go's zero value.
    #[default]
    Other,
}

impl LinkType {
    fn parse(value: &str) -> Self {
        match value {
            "SOFT" => Self::Soft,
            "HARD" => Self::Hard,
            _ => Self::Other,
        }
    }
}

#[derive(Debug)]
pub struct PackageDependency {
    pub ident: String,
    pub reference: String,
    /// Empty if not an alias.
    pub alias_name: String,
}

impl PackageDependency {
    pub fn is_alias(&self) -> bool {
        !self.alias_name.is_empty()
    }

    /// The locator the dependency resolves to: an alias resolves under its alias name.
    pub fn locator(&self) -> Locator {
        Locator {
            name: if self.is_alias() { self.alias_name.clone() } else { self.ident.clone() },
            reference: self.reference.clone(),
        }
    }
}

#[derive(Debug)]
pub struct PackageInfo {
    pub package_location: String,
    pub package_dependencies: Vec<PackageDependency>,
    pub link_type: LinkType,
    pub discard_from_lookup: bool,
    pub package_peers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locator {
    pub name: String,
    pub reference: String,
}

#[derive(Debug)]
pub struct FallbackExclusion {
    pub name: String,
    pub entries: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct PackageTrieData {
    pub(crate) ident: String,
    pub(crate) reference: String,
    pub(crate) info: Arc<PackageInfo>,
}

/// Maps the archive-relative location of each package to its registry entry, so a path can be
/// attributed to the package that owns it by walking its segments.
#[derive(Debug)]
pub(crate) struct PackageRegistryTrie {
    #[expect(dead_code, reason = "Recorded as in Go; only the registry map reads it back.")]
    path_segment: String,
    pub(crate) children_path_segments: FxHashMap<String, PackageRegistryTrie>,
    pub(crate) package_data: Option<PackageTrieData>,
}

#[derive(Debug)]
pub struct PnpManifestData {
    pub(crate) dir_path: String,
    pub(crate) file_name: &'static str,
    pub(crate) ignore_pattern_data: Option<regress::Regex>,
    pub(crate) enable_top_level_fallback: bool,
    pub(crate) fallback_pool: Vec<PackageDependency>,
    pub(crate) fallback_exclusion_map: FxHashMap<String, FallbackExclusion>,
    pub(crate) dependency_tree_roots: Vec<Locator>,
    pub(crate) package_registry_map: FxHashMap<String, FxHashMap<String, Arc<PackageInfo>>>,
    pub(crate) package_registry_trie: PackageRegistryTrie,
}

/// Reads the manifest Yarn wrote beside `manifest_dir`: its `.pnp.data.json` companion when
/// present, otherwise the payload embedded in `.pnp.cjs`.
pub fn parse_manifest_from_path(
    fs: &dyn FS,
    manifest_dir: &str,
) -> Result<PnpManifestData, String> {
    let data_path = tspath::combine_paths(manifest_dir, &[".pnp.data.json"]);
    let (pnp_data_string, file_name) = if let Some(data) = fs.read_file(&data_path) {
        (data, ".pnp.data.json")
    } else {
        let script_path = tspath::combine_paths(manifest_dir, &[".pnp.cjs"]);
        (extract_pnp_data_string_from_path(fs, &script_path)?, ".pnp.cjs")
    };

    let raw_data = unmarshal_manifest(&pnp_data_string)?;
    // The payload is as large as the manifest itself and the tree owns copies of its strings, so
    // the payload is freed before the registry is built out of the tree.
    drop(pnp_data_string);
    let mut manifest = parse_pnp_manifest(raw_data, manifest_dir);
    manifest.file_name = file_name;
    Ok(manifest)
}

/// Extracts the serialized manifest out of the loader script.
///
/// Decode just the outer string written by Yarn. In particular, an escaped apostrophe is
/// part of the payload and pairs of backslashes must survive for the JSON reader.
pub fn extract_pnp_data_string_from_path(fs: &dyn FS, path: &str) -> Result<String, String> {
    let pnp_script_string =
        fs.read_file(path).ok_or_else(|| format!("failed to read file: {path}"))?;
    let Some(location) = MANIFEST_REGEX.find(&pnp_script_string) else {
        return Err("we failed to locate the PnP data payload inside its manifest file. Did you manually edit the file?".to_string());
    };

    let mut payload = String::with_capacity(pnp_script_string.len());
    let mut chars = pnp_script_string[location.end()..].chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\'' => return Ok(payload),
            '\\' => match chars.next() {
                Some('\n') => {}
                Some('\r') => {
                    chars.next_if_eq(&'\n');
                }
                Some('n') => payload.push('\n'),
                Some('r') => payload.push('\r'),
                Some('t') => payload.push('\t'),
                Some(escaped) => payload.push(escaped),
                None => break,
            },
            c => payload.push(c),
        }
    }
    Err("unterminated PnP data payload".to_string())
}

pub fn parse_manifest_from_data(
    pnp_data_string: &str,
    manifest_dir: &str,
) -> Result<PnpManifestData, String> {
    Ok(parse_pnp_manifest(unmarshal_manifest(pnp_data_string)?, manifest_dir))
}

fn unmarshal_manifest(pnp_data_string: &str) -> Result<JsonMap, String> {
    match json::unmarshal(pnp_data_string) {
        Ok(Value::Object(raw_data)) => Ok(raw_data),
        Ok(_) => Err("failed to parse JSON PnP data: expected an object".to_string()),
        Err(err) => Err(format!("failed to parse JSON PnP data: {err}")),
    }
}

/// Reads the manifest from already-parsed data. Shapes the reader does not recognize are skipped,
/// as in Go, so a corrupt manifest parses to an empty registry instead of failing.
///
/// The tree is consumed: its strings move into the registry instead of being copied. The reference
/// shares them for free (a Go string is an immutable view), and a copy here would hold every string
/// of the manifest twice at the load's peak.
fn parse_pnp_manifest(raw_data: JsonMap, manifest_dir: &str) -> PnpManifestData {
    let mut data = PnpManifestData::new(manifest_dir);

    // A repeated key keeps its last value, as a Go map does.
    for (key, value) in raw_data {
        match key.as_str() {
            "dependencyTreeRoots" => {
                let Value::Array(roots) = value else { continue };
                for root in roots {
                    let Value::Object(root_map) = root else { continue };
                    let mut locator = Locator { name: String::new(), reference: String::new() };
                    for (field, field_value) in root_map {
                        match field.as_str() {
                            "name" => locator.name = into_string(field_value),
                            "reference" => locator.reference = into_string(field_value),
                            _ => {}
                        }
                    }
                    data.dependency_tree_roots.push(locator);
                }
            }
            "ignorePatternData" => {
                let ignore_pattern_data = into_string(value);
                if !ignore_pattern_data.is_empty() {
                    // Yarn compiles globs to JavaScript patterns with negative lookahead.
                    data.ignore_pattern_data = regress::Regex::new(&ignore_pattern_data).ok();
                }
            }
            "enableTopLevelFallback" => {
                data.enable_top_level_fallback = matches!(value, Value::Bool(true));
            }
            "fallbackPool" => data.fallback_pool = into_package_dependencies(value),
            "fallbackExclusionList" => {
                let Value::Array(exclusions) = value else { continue };
                for exclusion in exclusions {
                    let Some([name, entries]) = into_pair(exclusion) else { continue };
                    let name = into_string(name);
                    let entries = into_string_array(entries);
                    data.fallback_exclusion_map
                        .insert(name.clone(), FallbackExclusion { name, entries });
                }
            }
            "packageRegistryData" => {
                let Value::Array(registry_data) = value else { continue };
                for entry in registry_data {
                    let Some([ident, versions]) = into_pair(entry) else { continue };
                    let ident = into_string(ident);
                    let Value::Array(versions) = versions else { continue };
                    for version in versions {
                        let Some([reference, info]) = into_pair(version) else { continue };
                        let reference = into_string(reference);
                        let Value::Object(info_map) = info else { continue };
                        let package_info = Arc::new(into_package_info(info_map));
                        data.add_package_to_trie(&ident, &reference, &package_info);
                        data.package_registry_map
                            .entry(ident.clone())
                            .or_default()
                            .insert(reference, package_info);
                    }
                }
            }
            _ => {}
        }
    }

    data
}

impl PnpManifestData {
    fn new(dir_path: &str) -> Self {
        Self {
            dir_path: dir_path.to_string(),
            file_name: ".pnp.cjs",
            ignore_pattern_data: None,
            enable_top_level_fallback: false,
            fallback_pool: Vec::new(),
            fallback_exclusion_map: FxHashMap::default(),
            dependency_tree_roots: Vec::new(),
            package_registry_map: FxHashMap::default(),
            package_registry_trie: PackageRegistryTrie {
                path_segment: String::new(),
                children_path_segments: FxHashMap::default(),
                package_data: None,
            },
        }
    }

    fn add_package_to_trie(
        &mut self,
        ident: &str,
        reference: &str,
        package_info: &Arc<PackageInfo>,
    ) {
        let package_path =
            tspath::remove_trailing_directory_separator(&package_info.package_location);

        let mut current_trie = &mut self.package_registry_trie;
        for segment in package_path.split('/') {
            current_trie = current_trie
                .children_path_segments
                .entry(segment.to_string())
                .or_insert_with(|| PackageRegistryTrie {
                    path_segment: segment.to_string(),
                    children_path_segments: FxHashMap::default(),
                    package_data: None,
                });
        }

        current_trie.package_data = Some(PackageTrieData {
            ident: ident.to_string(),
            reference: reference.to_string(),
            info: Arc::clone(package_info),
        });
    }
}

fn into_package_info(info_map: JsonMap) -> PackageInfo {
    let mut info = PackageInfo {
        package_location: String::new(),
        package_dependencies: Vec::new(),
        link_type: LinkType::Other,
        discard_from_lookup: false,
        package_peers: Vec::new(),
    };
    for (field, value) in info_map {
        match field.as_str() {
            "packageLocation" => info.package_location = into_string(value),
            "packageDependencies" => info.package_dependencies = into_package_dependencies(value),
            "linkType" => info.link_type = LinkType::parse(&into_string(value)),
            "discardFromLookup" => info.discard_from_lookup = matches!(value, Value::Bool(true)),
            "packagePeers" => info.package_peers = into_string_array(value),
            _ => {}
        }
    }
    info
}

/// The two members of a two-element array, the shape most manifest entries take.
fn into_pair(value: Value) -> Option<[Value; 2]> {
    let Value::Array(items) = value else { return None };
    <[Value; 2]>::try_from(items).ok()
}

fn into_string(value: Value) -> String {
    match value {
        Value::String(text) => text,
        _ => String::new(),
    }
}

fn into_string_array(value: Value) -> Vec<String> {
    let Value::Array(items) = value else { return Vec::new() };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::String(text) => Some(text),
            _ => None,
        })
        .collect()
}

fn into_package_dependencies(value: Value) -> Vec<PackageDependency> {
    let Value::Array(items) = value else { return Vec::new() };
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let Some([ident, target]) = into_pair(item) else { continue };
        let ident = into_string(ident);
        match target {
            // A plain reference, or an alias: [aliasName, reference].
            Value::String(reference) => {
                result.push(PackageDependency { ident, reference, alias_name: String::new() });
            }
            alias @ Value::Array(_) => {
                if let Some([alias_name, reference]) = into_pair(alias) {
                    result.push(PackageDependency {
                        ident,
                        reference: into_string(reference),
                        alias_name: into_string(alias_name),
                    });
                }
            }
            _ => {}
        }
    }
    result
}
