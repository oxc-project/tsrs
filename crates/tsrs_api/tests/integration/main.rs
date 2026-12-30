#![recursion_limit = "256"]

mod arena_range_test;
mod batch_test;
mod build_test;
mod callbackfs_test;
mod checker {
    pub mod coverage_table;
    pub mod coverage_types;
    mod lease_tests;
    mod lifetime_tests;
    mod session_tests;
}
mod checker_query_test;
mod checker_serialization_test;
mod checker_test;
mod common;
mod config_memory_test;
mod config_test;
mod isolated;
mod memory_test;
mod merged_interface_test;
mod module_resolution_test;
mod nodehandle_test;
mod predecode_test;
mod printing_test;
mod program_test;
mod projecthandle_test;
mod raw_options_test;
mod requestfs_differential;
mod requestfs_lookup_test;
mod requestfs_rebase_test;
mod requestfs_test;
mod session_apistate_test;
mod session_completion_test;
mod session_program_test;
mod session_snapshot_filesystem_changes_test;
mod session_snapshot_filesystem_test;
mod sourcefile_test;
mod transpile_test;
