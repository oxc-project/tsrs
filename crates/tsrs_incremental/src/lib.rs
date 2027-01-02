// Port of Go's execute/incremental package: incremental programs, tsbuildinfo read/write and affected-file
// tracking.

mod affectedfileshandler;
pub mod buildinfo;
mod buildinfotosnapshot;
pub mod emit;
mod emitfileshandler;
pub mod host;
mod incremental;
pub mod program;
mod programtosnapshot;
pub mod referencemap;
pub mod snapshot;
mod snapshottobuildinfo;
pub mod statcache;

pub use buildinfo::*;
pub use host::{Host, create_host, get_m_time};
pub use incremental::{
    BuildInfoReader, new_build_info_reader, new_build_info_reader_with_canonical_diagnostics,
    read_build_info_program, register_build_info_read_phases,
};
pub use program::{
    Program, SemanticDiagnosticsState, SignatureUpdateKind, TestingData, new_program,
    new_program_without_ambient_references,
};
pub use programtosnapshot::global_file_order_changed;
pub use snapshot::{FileEmitKind, FileInfo, compute_hash, get_file_emit_kind};
pub use snapshottobuildinfo::snapshot_to_build_info;
pub use statcache::{
    CachedSourceEntry, DirListingSnapshot, EntryStat, FileStat, SnapshotClock, StatCache, StatDiff,
    StatRecordingFS, VerifiedReuse, default_stat_cache_dir, hash_config_files, hash_root_files,
    probe_entry_stat, prune_stat_cache_dir, read_stat_cache, resolve_default_stat_cache_dir,
    stat_cache_path_for, write_stat_cache,
};
