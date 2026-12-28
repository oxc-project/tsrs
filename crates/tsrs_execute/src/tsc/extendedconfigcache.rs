use std::sync::Mutex;

use rustc_hash::FxHashMap;
use tsrs_core::P;
use tsrs_core::tspath::Path;
use tsrs_tsoptions::{self as tsoptions, ExtendedConfigCacheEntry, ParseConfigHost};

// extendedConfigCache is a minimal implementation of tsoptions.ExtendedConfigCache.
// It stores cached entries permanently.
impl<'db> ExtendedConfigCache<'db> {
    pub fn new(db: tsrs_compiler::ProgramDb<'db>) -> Self {
        Self { db, m: Mutex::default() }
    }
}
pub struct ExtendedConfigCache<'db> {
    db: tsrs_compiler::ProgramDb<'db>,
    m: Mutex<FxHashMap<Path, P<'db, ExtendedConfigCacheEntry<'db>>>>,
}

impl<'db> tsoptions::ExtendedConfigCache<'db> for ExtendedConfigCache<'db> {
    fn get_extended_config(
        &self,
        file_name: &str,
        path: &Path,
        resolution_stack: &[Path],
        host: &dyn ParseConfigHost,
    ) -> P<'db, ExtendedConfigCacheEntry<'db>> {
        if let Some(entry) = self.m.lock().unwrap().get(path) {
            return *entry;
        }
        let _outer = self.outlives_programs.then(tsrs_core::arena::enter_thread_arena);
        // Parsing may recurse into this cache for nested `extends`, so it runs without the lock held.
        let entry = tsoptions::parse_extended_config(
            self.db,
            file_name,
            path.clone(),
            resolution_stack,
            host,
            Some(self),
        );
        *self.m.lock().unwrap().entry(path.clone()).or_insert(entry)
    }
}
