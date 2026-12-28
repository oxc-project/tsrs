// The compiler graph now includes the concrete checker payloads in its Send and Sync proofs.
#![recursion_limit = "256"]

// The fourslash subprocess server (src/main.rs runs it), a library so the integration tests can call it.

#[cfg(unix)]
pub mod unix;
