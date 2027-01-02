//! Yarn Plug'n'Play (`internal/pnp`): the manifest Yarn writes in place of a `node_modules`
//! tree, and the resolution the compiler performs through it.

use std::sync::Arc;

/// The archive overlay the entrypoints wrap their file system in (Go `internal/vfs/pnpvfs`).
pub fn pnpvfs_from(fs: Arc<dyn tsrs_vfs::FS>) -> tsrs_vfs::pnpvfs::PnpVfs<Arc<dyn tsrs_vfs::FS>> {
    tsrs_vfs::pnpvfs::PnpVfs::new(fs)
}

pub mod manifestparser;
pub mod messages;
pub mod pnp;
pub mod pnpapi;
