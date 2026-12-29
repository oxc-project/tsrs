//! A session owns the file, configuration and program graphs. A new program
//! can share records with earlier versions. Cache references track which
//! versions are in use. The checker pool manages its own records and leases.

use tsrs_compiler::Program;

pub fn log_program(program: &Program<'_>) {
    log_region(|| {
        format!("program {program:p}: created ({} source files)", program.source_files().len())
    });
}

// `TSRS_REGION_LOG=1`: one stderr line per program created and per disposed checker freed / parked.
pub fn log_region(msg: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("TSRS_REGION_LOG").is_some_and(|v| v == "1")) {
        eprintln!("regions: {}", msg());
    }
}
