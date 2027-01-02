// The `tsrs` binary's API and LSP modes and its interrupt handling (src/main.rs dispatches to them), a library so the
// integration tests can call them.

pub mod api;
pub mod lsp;
pub mod memmove;
mod platform;
pub mod signals;

/// Names the tsrs commit this crate is built from (build.rs) for the `tsrsVersion` in `.tsbuildinfo`. `main` and every
/// entry point here that can build call it first.
pub fn set_source_commit() {
    tsrs_incremental::set_source_commit(env!("TSRS_SOURCE_COMMIT"));
}
