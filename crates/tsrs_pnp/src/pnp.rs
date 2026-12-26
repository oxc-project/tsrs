//! Yarn Plug'n'Play (Go `internal/pnp/pnp.go`).
//!
//! Yarn Plug'n'Play is the default installation strategy in modern releases of Yarn. Yarn `PnP`
//! generates a single Node.js loader file in place of the typical `node_modules` folder. This loader
//! file, named .pnp.cjs, contains all information about your project's dependency tree, informing
//! your tools as to the location of the packages on the disk and letting them know how to resolve
//! require and import calls.
//!
//! The full specification is available at <https://yarnpkg.com/advanced/pnp-spec>.

use std::sync::Arc;

use tsrs_core::tspath;
use tsrs_vfs::FS;

use crate::pnpapi::PnpApi;

/// Builds the API for the closest manifest above `file_path`, or `None` when there is none.
pub fn init_pnp_api(fs: Arc<dyn FS>, file_path: &str) -> Option<PnpApi> {
    let manifest = PnpApi::new(Arc::clone(&fs), file_path).find_closest_pnp_manifest().ok()?;
    Some(PnpApi::from_manifest(manifest, fs, file_path))
}

pub fn is_pnp_loader_file(path: &str) -> bool {
    matches!(path.rsplit('/').next(), Some(".pnp.cjs" | ".pnp.data.json"))
}

/// Locate the installation without reading it. A solution build can share the parsed
/// manifest and archive cache across all of the workspaces in the installation.
pub fn manifest_directory(fs: &dyn FS, path: &str) -> Option<String> {
    let mut directory = tspath::get_normalized_absolute_path(path, "/");
    loop {
        if fs.file_exists(&tspath::combine_paths(&directory, &[".pnp.cjs"]))
            || fs.file_exists(&tspath::combine_paths(&directory, &[".pnp.data.json"]))
        {
            return Some(directory);
        }
        let parent = tspath::get_directory_path(&directory);
        if parent == directory {
            return None;
        }
        directory = parent;
    }
}

/// The file system and API a compiler host needs for a project Yarn installed with Plug'n'Play.
///
/// This is the pair every entrypoint builds in the same way: the API for the closest manifest above
/// `file_path`, and `fs` wrapped in the archive overlay that reads the packages the manifest
/// points at. The manifest itself is read from `fs` before it is wrapped, since it is a file in
/// the project and never inside an archive. `None` means no manifest covers the path, and the
/// caller keeps `fs` as it is.
pub fn init_pnp_project(fs: Arc<dyn FS>, file_path: &str) -> Option<(Arc<dyn FS>, Arc<PnpApi>)> {
    let pnp_api = init_pnp_api(Arc::clone(&fs), file_path)?;
    Some(pnp_project_for(fs, Arc::new(pnp_api)))
}

/// The pair `init_pnp_project` builds, for a manifest the caller already read.
///
/// `fs` is wrapped in the archive overlay and returned with the API itself. The reference reads the
/// manifest once per process (`tsc/cmd/tsc/sys.go`), and a caller that has it must not parse it
/// again.
pub fn pnp_project_for(fs: Arc<dyn FS>, pnp_api: Arc<PnpApi>) -> (Arc<dyn FS>, Arc<PnpApi>) {
    (Arc::new(crate::pnpvfs_from(fs)), pnp_api)
}
