//! Loader state retained by a program and its outstanding resolution requests.
//! Each graph owns its worker allocations directly. Only leaf registration
//! needs a loader-wide index.

#[derive(Default)]
pub struct ProgramRegions {
    pub(crate) candidates: crate::fileregions::Registry,
}
