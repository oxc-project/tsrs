use std::sync::Mutex;

use rustc_hash::FxHashMap;
use tsrs_core::P;
use tsrs_core::tspath::Path;
use tsrs_tsoptions::{self as tsoptions, ExtendedConfigCacheEntry, ParseConfigHost};

// extendedConfigCache is a minimal implementation of tsoptions.ExtendedConfigCache.
// It stores cached entries permanently.
#[derive(Default)]
pub struct ExtendedConfigCache {
    m: Mutex<FxHashMap<Path, P<ExtendedConfigCacheEntry>>>,
    // tsrs-only (Go's GC): the cache is kept while programs that ask it for entries are freed.
    outlives_programs: bool,
}

impl ExtendedConfigCache {
    /// tsrs-only: the cache of a `--watch` session. A program that loads a referenced project's config asks for an
    /// entry with its own region as the allocation target (`tsrs_compiler::ProgramRegions`), which is freed before the
    /// cache is, so the entries go to the thread's own arena. An API build (`Orchestrator::enter_api_region`) frees
    /// its cache with its regions, so its entries stay in them.
    pub(crate) fn for_watch() -> ExtendedConfigCache {
        ExtendedConfigCache { outlives_programs: true, ..Default::default() }
    }
}

impl tsoptions::ExtendedConfigCache for ExtendedConfigCache {
    fn get_extended_config(
        &self,
        file_name: &str,
        path: &Path,
        resolution_stack: &[Path],
        host: &dyn ParseConfigHost,
    ) -> P<ExtendedConfigCacheEntry> {
        if let Some(entry) = self.m.lock().unwrap().get(path) {
            return *entry;
        }
        let _outer = self.outlives_programs.then(tsrs_core::arena::enter_thread_arena);
        // Parsing may recurse into this cache for nested `extends`, so it runs without the lock held.
        let entry = tsoptions::parse_extended_config(
            file_name,
            path.clone(),
            resolution_stack,
            host,
            Some(self),
        );
        *self.m.lock().unwrap().entry(path.clone()).or_insert(entry)
    }
}
