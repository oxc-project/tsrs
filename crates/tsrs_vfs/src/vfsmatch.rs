#[expect(
    clippy::module_inception,
    reason = "The module path preserves the upstream Go package and file layout."
)]
pub mod vfsmatch;

pub mod readlimit;

pub use self::vfsmatch::*;
