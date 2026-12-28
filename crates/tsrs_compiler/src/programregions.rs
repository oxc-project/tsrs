// tsrs-only: regions for what building a program allocates, freed when nothing uses the program's data
// any more (tsrs_execute watcher.rs: with the programs updated from it). The file loader allocates on the calling
// thread and on the worker pool (`fileloader::process_all_program_files`, `filesParser`), which other programs share
// under `tsc -b --watch`, so each thread gets a region of its own and every loader job enters it.
//
// Unregistered regions prevent owner-based routing from locking another thread's loader region while its job
// waits on the worker pool.

use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use rustc_hash::FxHashMap;
use tsrs_ast::SourceFile;
use tsrs_core::P;
use tsrs_core::arena::{Region, RegionScope, current_region};
use tsrs_tsoptions::ParsedCommandLine;

/// First chunk of a thread's region. A program touches about one region per loader thread (38 on 32 cores), most of
/// which hold little (about 200 KiB on average for kibana's projects). A first chunk of at most a quarter of a slab
/// (`arena::SLAB_SIZE`, 1 MiB) is carved from the thread's shared slab; a larger one takes a slab of its own that
/// counts in full against the compressed-pointer range (#1357: 1 MiB first chunks held 27 of the 32 GiB with 5 GiB
/// used when all of kibana's projects were open). Regions grow by a quarter of their size.
const FIRST_CHUNK: usize = 64 << 10;

#[derive(Default)]
pub struct ProgramRegions(
    Mutex<FxHashMap<ThreadId, Region>>,
    /// The regions of the program's own files, when files get one each (fileregions.rs). The files themselves are in
    /// the loader regions above, so both go together.
    pub(crate) crate::fileregions::Registry,
);

impl ProgramRegions {
    /// Inspect loader ownership without allowing a caller to drain a live
    /// program's regions. Release the map lock before inspecting any chunks.
    pub fn contains_address(&self, address: usize) -> bool {
        let regions: Vec<_> = self.0.lock().unwrap().values().cloned().collect();
        regions.iter().any(|region| {
            region.chunks().iter().any(|&(start, size)| address.wrapping_sub(start) < size)
        })
    }

    /// Makes this thread's region of the set the allocation target until the scope is dropped.
    fn enter(&self) -> RegionScope {
        let region = self
            .0
            .lock()
            .unwrap()
            .entry(std::thread::current().id())
            .or_insert_with(|| Region::new_scratch(FIRST_CHUNK))
            .clone();
        region.enter()
    }
}

/// `ProgramRegions::enter` if the program has regions.
pub fn enter(regions: Option<&ProgramRegions>) -> Option<RegionScope> {
    regions.map(ProgramRegions::enter)
}

// The incoming handle must still be live. An unregistered scratch allocation
// can also be pinned when its owner is the active allocation target.
fn owner_of<T>(value: P<T>) -> Option<Region> {
    if let Some(owner) = current_region()
        && tsrs_core::ptr::allocated_here(value)
    {
        return Some(owner);
    }
    Region::containing(value.addr())
}

/// The command line may predate the build. Rebuilds and incremental edits
/// share these inputs even when they create a fresh loader.
pub fn config_regions(config: P<ParsedCommandLine>) -> Option<Arc<[Region]>> {
    let mut owners = Vec::new();
    for owner in [
        owner_of(config),
        config.compiler_options().and_then(owner_of),
        config.config_file.and_then(owner_of),
        config.config_file.and_then(|file| owner_of(file.source_file)),
    ]
    .into_iter()
    .chain(config.errors.iter().copied().map(owner_of))
    .flatten()
    {
        if !owners.iter().any(|existing| owner.ptr_eq(existing)) {
            owners.push(owner);
        }
    }
    (!owners.is_empty()).then(|| owners.into())
}

/// Pins in program file order. Cloning an existing version preserves the
/// exact owners of unchanged files without another registry lookup. Loader
/// and CLI leaf regions already have separate owners and are unregistered.
#[derive(Clone, Default)]
pub struct FileOwners(Box<[Option<Region>]>);

impl FileOwners {
    pub fn new(files: &[P<SourceFile>], base: Option<&Region>) -> Self {
        let mut owners = Region::containing_all(files.iter().map(|file| file.addr()));
        if let Some(base) = base {
            for slot in &mut owners {
                if slot.as_ref().is_some_and(|owner| base.ptr_eq(owner)) {
                    *slot = None;
                }
            }
        }
        if owners.iter().all(Option::is_none) {
            return Self::default();
        }
        Self(owners.into_boxed_slice())
    }

    pub fn replace(&mut self, files: &mut [P<SourceFile>], index: usize, file: P<SourceFile>) {
        // A host may hand back the previous copy. Its scratch owner may
        // no longer be active, so keep the original pin in that case.
        if files[index] == file {
            return;
        }
        files[index] = file;
        let owner = owner_of(file);
        if self.0.is_empty() {
            if owner.is_none() {
                return;
            }
            self.0 = vec![None; files.len()].into_boxed_slice();
        }
        self.0[index] = owner;
    }
}
