// Memory regions of the language server (docs/LSP.md "Memory plan for a long-lived server"; not in Go, where the GC
// frees a program version and everything only it refers to).
//
// A program version owns:
// - its own region: what `CreateProgram` allocated (the cloned file list and resolution data of a reused program,
//   or everything a full build allocated on the calling thread);
// - the base region: the full build's region, shared by every version cloned from it (`UpdateProgram` hands the
//   shared processed-file data to the next version);
// - a share of the full build's loader regions (`tsrs_compiler::ProgramRegions`), which also hold the symlink cache;
// - the regions of its source files (each parsed file version has one, see parsecache.rs);
// - through its checker pool, the checkers' regions.
//
// `programOwner` is held by every `Project` value that refers to the program (projects are cloned per snapshot and
// live as long as a snapshot or a language service refers to them), so it is dropped once no project value refers to
// the program any more. Dropping it frees the checkers and their regions, then its `Arc<Program>`, then the regions.
//
// The `Program` usually goes with that `Arc`, but another holder can outlive the regions: a `LanguageService` drops
// its `host` (the snapshot, which may hold the last owner) before its `program`. That is safe because dropping a
// `Program` without checkers reads nothing in the regions; such a holder must only drop it, not read its files or
// other arena data.

use std::sync::Arc;

use tsrs_compiler::Program;
use tsrs_core::arena::Region;

use crate::checkerpool::CheckerPoolImpl;

pub struct ProgramOwner {
    program: Arc<Program>,
    checker_pool: Option<Arc<CheckerPoolImpl>>,
    // Dropped in this order, after `drop` freed the checkers and the program's reference (above) went. No project value
    // or held checker refers to the program then; whoever still has an `Arc<Program>` may only drop it (see the file
    // comment).
    region: Region,
    pub(crate) base: Region,
    files: Vec<Region>,
}

impl ProgramOwner {
    pub(crate) fn new(
        program: Arc<Program>,
        checker_pool: Option<Arc<CheckerPoolImpl>>,
        region: Region,
        base: Region,
    ) -> ProgramOwner {
        let files = Region::containing_all(program.source_files().iter().map(|f| f.addr()))
            .into_iter()
            .flatten()
            .collect();
        log_region(|| {
            format!(
                "program {:p}: created (region {} KiB, base {} KiB)",
                program,
                region.allocated_bytes() >> 10,
                base.allocated_bytes() >> 10
            )
        });
        ProgramOwner { program, checker_pool, region, base, files }
    }
}

impl Drop for ProgramOwner {
    fn drop(&mut self) {
        log_region(|| {
            format!(
                "program {:p}: freed ({} files, region {} KiB)",
                self.program,
                self.files.len(),
                self.region.allocated_bytes() >> 10
            )
        });
        if let Some(pool) = &self.checker_pool {
            pool.free_checkers();
        }
    }
}

// `TSRS_REGION_LOG=1`: one stderr line per program created / freed and per disposed checker freed / parked.
pub fn log_region(msg: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("TSRS_REGION_LOG").is_some_and(|v| v == "1")) {
        eprintln!("regions: {}", msg());
    }
}
