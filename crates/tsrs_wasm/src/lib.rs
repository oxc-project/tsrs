#![deny(unsafe_code)]
#![expect(
    clippy::multiple_crate_versions,
    reason = "the WIT generator uses heck 0.5 while ouroboros uses 0.4"
)]

// tsc as a WebAssembly module (wasm32-wasip1) over a host file system: notes/wasm-build.md has the design and the
// numbers, npm/tsrs-wasm the JS host.
//
// Each instance compiles one request. The host passes the request bytes and receives
// the exit status and optional JSON reply. tsc's normal output goes to WASI fd 1.
// Request: NUL-separated UTF-8, `cwd \0 flags` then `\0 arg` per tsc argument; flags is the decimal of the
// REQUEST_* bits. A panic prints Rust's message on stderr and exits with status 5 (native tsrs's status for a panicked
// driver thread). A trap (shadow-stack overflow, allocation failure) never returns here; the JS host maps it to 5 too.

mod host;
mod json;
mod sys;

use std::io::Write;
use std::sync::Arc;

use tsrs_execute::tsc::System;

/// Reply with the diagnostics as a JSON array of `DiagnosticResponse` (UTF-16 positions) instead of printing them.
const REQUEST_JSON_DIAGNOSTICS: u32 = 1;
/// The host file system is case-insensitive.
const REQUEST_CASE_INSENSITIVE: u32 = 2;
/// stdout is a terminal (the default for `--pretty`).
const REQUEST_TTY: u32 = 4;

struct Request {
    cwd: String,
    flags: u32,
    args: Vec<String>,
}

fn parse_request(request: &[u8]) -> Request {
    let mut fields =
        request.split(|&b| b == 0).map(|f| tsrs_core::utf8::from_utf8_lossy(f).into_owned());
    let cwd = fields.next().unwrap_or_default();
    let flags = fields.next().and_then(|f| f.parse::<u32>().ok()).unwrap_or(0);
    Request { cwd, flags, args: fields.collect() }
}

/// Runs one request: (exit status, reply bytes). Target-independent, so native tests drive it over `host::test_host`.
pub fn run(request: &[u8]) -> (i32, Vec<u8>) {
    run_with_output(request, Box::new(std::io::BufWriter::new(std::io::stdout())))
}

fn run_with_output(request: &[u8], out: Box<dyn Write + Send>) -> (i32, Vec<u8>) {
    // The one-thread rayon pool must exist before any other rayon use (tsrs_compiler::worker_pool).
    tsrs_compiler::worker_pool();
    let request = parse_request(request);
    let diagnostics =
        (request.flags & REQUEST_JSON_DIAGNOSTICS != 0).then(|| Arc::new(json::Reply::new()));
    let sink = diagnostics.as_ref().map(|reply| {
        let reply = Arc::clone(reply);
        let sink: sys::Sink = Box::new(move |d| reply.push(&d));
        sink
    });
    let sys = Arc::new(sys::WasmSys::new(
        &request.cwd,
        request.flags & REQUEST_CASE_INSENSITIVE == 0,
        request.flags & REQUEST_TTY != 0,
        sink,
        out,
    ));
    // The WebAssembly build has no signals (Go's platform_wasip1 notifySignals is a no-op).
    let config = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let result = tsrs_execute::execute::command_line_shared(
        db,
        &tsrs_compiler::Context::default(),
        Arc::<sys::WasmSys>::clone(&sys),
        request.args,
    );
    sys.flush();
    let reply = match diagnostics {
        Some(reply) => reply.finish(),
        None => Vec::new(),
    };
    (result.status as i32, reply)
}

#[cfg(target_family = "wasm")]
#[expect(
    clippy::mem_forget,
    clippy::same_length_and_capacity,
    reason = "wit-bindgen transfers boxed slices through the canonical ABI"
)]
mod abi {
    // The canonical ABI owns the request, reply and file data. No buffer
    // has to remain live between calls to the compiler or the host.
    wit_bindgen::generate!({
        inline: "
            package tsrs:driver;
            world compiler {
                variant response { data(list<u8>), not-found, error(list<u8>) }
                import fs: func(op: u32, arg: list<u8>) -> response;
                export compile: func(request: list<u8>) -> tuple<s32, list<u8>>;
            }
        ",
    });

    #[expect(
        unsafe_code,
        reason = "wit-bindgen generates the canonical ABI export and post-return adapters"
    )]
    mod exports {
        use crate::Compiler;
        super::export!(Compiler with_types_in super);
    }
}

#[cfg(target_family = "wasm")]
struct Compiler;

#[cfg(target_family = "wasm")]
impl abi::Guest for Compiler {
    fn compile(request: Vec<u8>) -> (i32, Vec<u8>) {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            default_hook(info);
            std::process::exit(tsrs_execute::tsc::ExitStatus::NotImplemented as i32);
        }));
        run(&request)
    }
}

#[cfg(test)]
mod tests;
