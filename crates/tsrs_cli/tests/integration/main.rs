// The binary's allocator (src/main.rs), so the in-process API builds and their RSS checks run as they do in `tsrs`.
#[cfg(not(any(feature = "system-alloc", miri)))]
#[global_allocator]
static GLOBAL: mimalloc_safe::MiMalloc = mimalloc_safe::MiMalloc;

#[cfg(not(any(feature = "system-alloc", miri)))]
tsrs_core::install_mimalloc_heap_policy!();

/// Per-process temporary directory for `TSRS_STAT_CACHE_DIR` so integration tests never write
/// sidecars into the user's default OS cache directory.
pub(crate) fn test_stat_cache_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("tsrs-cli-test-statcache-{}", std::process::id()))
}

mod api_contentmapper;
mod api_cwd_rooted;
mod api_memory_test;
mod api_test;
mod async_generator_missing_yield_type;
mod base_type_cycle_entry;
mod base_type_cycle_reset_indexed_access;
mod broken_pipe;
mod build_checker_defaults;
mod build_free_programs;
mod build_info_caret_directory;
mod build_mem_split;
mod build_project_path_trailing_slash;
mod build_shared_lib_ids;
mod build_verbose_caret_directory;
mod buildinfo_name_config_drive_stem;
mod buildinfo_root_empty_array_omitted;
mod buildinfo_tsrs_version;
mod buildinfo_tuple_array_length;
mod circular_constraint_location;
mod cli_option_name_unicode_lowercase;
mod common_source_dir_config_dir;
mod dead_return_inference;
mod declaration_paths_names;
mod declaration_specifier_caret_directory;
mod default_emit;
mod deferred_type_argument_check;
mod document_identifier_trailing_slash;
mod document_uri_trailing_slash_not_normalized;
mod fast_type_memos;
mod flow_limit;
mod flow_memo;
mod free_leaf_files;
mod generate_trace;
mod heap_thp;
mod include_drive_like_directory;
mod include_rooted_dot_segments;
mod incremental_stat_skip;
mod indexed_access_during_base_cycle;
mod indexed_access_during_member_resolution;
mod inferred_types_file_name_suffix;
mod instantiation_count;
mod invalid_utf8_argument;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod isolated;
mod jsdoc_callback_strip_internal;
mod jsx_numeric_entities;
mod key_property_instantiation_budget;
mod lazy_dts_build;
mod lint_mode;
mod locale_grandfathered;
mod lone_surrogate_path_valid_utf8;
mod ls_resolve_file_not_normalized;
mod lsp_edit_resolutions;
mod maproot_not_resolved;
mod memmove;
mod merged_interface_check_site;
mod no_emit_on_error_batch;
mod nonblocking_stdout;
mod npm_lib_path;
mod outdir_drive_like_segment;
mod overlay_files_missing_from_path_completions;
mod package_id_load_order;
mod package_main_directory_stem_match;
mod parse_command_line_file_names_not_rooted;
mod peer_dependencies_node_modules_prefix;
mod pretty_mid_character_position;
mod pretty_reversed_diagnostic_range;
mod process_ending_index_directory;
mod program_path_case_sensitivity;
mod recycle_checkers;
mod reference_path_resolve_file;
mod rewrite_import_cross_drive_reference;
mod shared_interface_base_types;
mod shared_results_cached_error;
mod shared_results_default;
mod shared_results_diagnostics;
mod shared_results_reuse;
mod show_config;
mod sourcemap_mid_character_position;
mod split_check;
mod symbol_name_literal_clone;
mod sys_unix_test;
mod trace_resolution_order;
mod union_too_complex_cross_product;
mod unsupported_commands;
mod watch_b_stale_reference_config;
mod watch_linux;
mod watch_macos;
mod watch_mem_split;
mod watch_windows;
mod watched_file_ignored_path_raw_uri;
