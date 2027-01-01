#![deny(unsafe_code)]

// The `tsrs` binary's API and LSP modes and its interrupt handling (src/main.rs dispatches to them), a library so the
// integration tests can call them.

pub mod api;
pub mod lsp;
#[expect(unsafe_code, reason = "implements the upstream C memmove boundary")]
pub mod memmove;
mod platform;
pub mod signals;
