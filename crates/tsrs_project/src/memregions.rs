// Memory regions of the language server (docs/LSP.md "Memory plan for a long-lived server"; not in Go, where the GC
// frees a program version and everything only it refers to).
//
// A program version owns:
// - the active loader and configuration regions, retained by the compiler;
// - the base region: the full build's region, shared by every version cloned from it (`UpdateProgram` hands the
//   shared processed-file data to the next version);
// - a share of the full build's loader regions (`tsrs_compiler::ProgramRegions`), which also hold the symlink cache;
// - the regions of its source files (each parsed file version has one, see parsecache.rs);
// - through its checker pool, the checkers' regions.
//

use tsrs_compiler::Program;
use tsrs_core::arena::Region;

/// The compiler captures these owners before publishing the program.
pub fn log_program_region(program: &Program<'_>, region: &Region) {
    log_region(|| {
        format!("program {program:p}: created (region {} KiB)", region.allocated_bytes() >> 10)
    });
}

// `TSRS_REGION_LOG=1`: one stderr line per program created and per disposed checker freed / parked.
pub fn log_region(msg: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("TSRS_REGION_LOG").is_some_and(|v| v == "1")) {
        eprintln!("regions: {}", msg());
    }
}
