// The compiler graph now includes the concrete checker payloads in its Send and Sync proofs.
#![recursion_limit = "256"]

mod dynamic_queue_test;
mod lsptestutil;
mod lspwatcher_test;
mod progress_test;
#[cfg(unix)]
mod server_apisession_test;
mod server_autoimport_test;
mod server_contentmapper_internal_test;
mod server_contentmapper_test;
mod server_documenthighlight_test;
mod server_flakydiagnostics_test;
mod server_initoptions_log_test;
mod server_progress_test;
mod server_projectinfo_test;
mod server_test;
mod stack_sanitizer_test;
mod workerpool_test;

mod server_crossproject_test;
