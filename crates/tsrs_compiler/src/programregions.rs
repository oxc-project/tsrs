// tsrs-only: regions for what building a program allocates, freed when nothing uses the program's data
// any more (tsrs_execute watcher.rs: with the programs updated from it). The file loader allocates on the calling
// thread and on the worker pool (`fileloader::process_all_program_files`, `filesParser`), which other programs share
// under `tsc -b --watch`, so each thread gets a region of its own and every loader job enters it.
//
// Unregistered regions prevent owner-based routing from locking another thread's loader region while its job
// waits on the worker pool.

use std::sync::Mutex;
use std::thread::ThreadId;

use rustc_hash::FxHashMap;
use tsrs_core::arena::{Region, RegionScope};

/// First chunk of a thread's region. A program touches about one region per loader thread (38 on 32 cores), most of
/// which hold little (about 200 KiB on average for kibana's projects). A first chunk of at most a quarter of a slab
/// (`arena::SLAB_SIZE`, 1 MiB) is carved from the thread's shared slab; a larger one takes a slab of its own that
/// counts in full against the compressed-pointer range (#1357: 1 MiB first chunks held 27 of the 32 GiB with 5 GiB
/// used when all of kibana's projects were open). Regions grow by a quarter of their size.
const FIRST_CHUNK: usize = 64 << 10;

#[derive(Default)]
pub struct ProgramRegions(
    pub Mutex<FxHashMap<ThreadId, Region>>,
    /// The regions of the program's own files, when files get one each (fileregions.rs). The files themselves are in
    /// the loader regions above, so both go together.
    pub(crate) crate::fileregions::Registry,
);

impl ProgramRegions {
    /// Makes this thread's region of the set the allocation target until the scope is dropped.
    fn enter(&self) -> ProgramRegionScope {
        // Loading files unwinds safely to the snapshot request that builds the program (`tsrs --api`).
        let unwinds = tsrs_core::ptr::range_exhaustion_unwinds();
        let thread = std::thread::current().id();
        let existing = self.0.lock().unwrap().get(&thread).cloned();
        let region = existing.unwrap_or_else(|| {
            // Made with the set unlocked: making it can unwind, which must not poison the set for the other threads.
            let region = Region::new_scratch(FIRST_CHUNK);
            self.0.lock().unwrap().insert(thread, region.clone());
            region
        });
        ProgramRegionScope { _region: region.enter(), _unwinds: unwinds }
    }
}

/// `ProgramRegions::enter`.
pub struct ProgramRegionScope {
    _region: RegionScope,
    _unwinds: tsrs_core::ptr::RangeExhaustionUnwinds,
}

/// `ProgramRegions::enter` if the program has regions.
pub fn enter(regions: Option<&ProgramRegions>) -> Option<ProgramRegionScope> {
    regions.map(ProgramRegions::enter)
}
