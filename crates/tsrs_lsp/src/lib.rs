// The compiler graph now includes the concrete checker payloads in its Send and Sync proofs.
#![recursion_limit = "256"]
#![forbid(unsafe_code)]

// Go internal/lsp: the language server (docs/LSP.md).

pub mod dynamic_queue;
mod logger;
mod lsconsts;
pub mod lspwatcher;
pub mod progress;
pub mod server;
pub mod stack_sanitizer;
pub mod workerpool;

pub use server::{
    NpmInstallFunc, Reader, Server, ServerOptions, SpawnFunc, Writer, new_server, to_reader,
    to_writer,
};
