// The API server as a WebAssembly reactor: tsc/cmd/tsc/wasmapi_wasip1.go over tsc/internal/api/wasmreactor, with the
// exports that npm/tsrs/src/wasm/transport.ts drives. notes/wasm-build.md, "The API module", has the design.
//
// It differs from Go in two ways, both because this target can neither suspend a stack nor unwind one:
// - The client answers a callback inside the `tsrs_host.call_client` import, not between two `receive_message` calls.
// - A panic ends the instance: `tsrs_host.panic` throws its message, and the transport refuses the instance after that.

#![cfg(target_family = "wasm")]

mod host;
mod memfs;

use std::cell::RefCell;
use std::sync::Arc;

use serde::Deserialize;

use tsrs_api::adapter::{ClientConnAdapter, SessionHandler};
use tsrs_api::{Session, SessionOptions};
use tsrs_api_transport::{CallbackConfig, CallbackFs, MessageType, ReactorConn};
use tsrs_core::tspath;
use tsrs_vfs::{FS, bundled};

use memfs::MemFs;

// Statuses returned by exports. `receive_message` otherwise returns the `MessageType` of the message it received.
const STATUS_OK: u32 = 0;
const STATUS_FAILED: u32 = 1;
const STATUS_ABSENT: u32 = 2;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Options {
    cwd: String,
    use_case_sensitive_file_names: Option<bool>,
    collect_timing: bool,
}

struct Message {
    message_type: MessageType,
    method: String,
    payload: Vec<u8>,
}

/// One session (Go `wasmreactor.Reactor`).
struct Reactor {
    options: Options,
    files: Arc<MemFs>,
    conn: Option<Arc<ReactorConn>>,
    /// The message the client sent last and the server has not read yet.
    inbox: Option<Message>,
}

#[derive(Default)]
struct ResponseBuffer {
    bytes: Vec<u8>,
    method_len: usize,
}

// Callbacks re-enter the exports, so no borrow may be held while a request runs.
thread_local! {
    static REACTOR: RefCell<Option<Reactor>> = const { RefCell::new(None) };
    static REQUEST: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static RESPONSE: RefCell<ResponseBuffer> =
        const { RefCell::new(ResponseBuffer { bytes: Vec::new(), method_len: 0 }) };
}

impl Reactor {
    fn new(mut options: Options) -> Reactor {
        options.cwd = tspath::to_rooted_path(&options.cwd, "/");
        let case_sensitive = options.use_case_sensitive_file_names.unwrap_or(true);
        Reactor { options, files: Arc::new(MemFs::new(case_sensitive)), conn: None, inbox: None }
    }

    /// Starts the server, delegating the named file system operations to the client.
    fn start(&mut self, callbacks: &[String]) -> Result<(), String> {
        if self.conn.is_some() {
            return Err("the server has already started".to_string());
        }
        let config = CallbackConfig::parse(callbacks)?;
        let base: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::clone(&self.files)));
        let fs =
            Arc::new(CallbackFs::new(base, &config, self.options.use_case_sensitive_file_names));
        let session_fs: Arc<dyn FS> = Arc::<CallbackFs>::clone(&fs);
        let cwd = self.options.cwd.clone();
        let session =
            Session::new(SessionOptions::new(cwd, bundled::default_lib_path(), session_fs, true));
        let conn = ReactorConn::new(host::call, self.options.collect_timing, |caller| {
            fs.set_connection(Arc::clone(&caller));
            session.set_connection(Arc::new(ClientConnAdapter(caller)));
            Arc::new(SessionHandler(session))
        });
        self.conn = Some(Arc::new(conn));
        Ok(())
    }

    fn send(&mut self, message: Message) -> Result<(), String> {
        if self.conn.is_none() {
            return Err("the server has not started".to_string());
        }
        if self.inbox.is_some() {
            return Err("a message is already waiting for the server".to_string());
        }
        self.inbox = Some(message);
        Ok(())
    }

    fn path(&self, path: &[u8]) -> String {
        tspath::to_rooted_path(&tsrs_core::utf8::from_utf8_lossy(path), &self.options.cwd)
    }
}

/// Runs the request in the inbox to its reply.
fn receive() -> Result<Message, String> {
    let (conn, message) = with_reactor(|reactor| {
        let conn = reactor.conn.clone().ok_or("the server has not started")?;
        let message = reactor.inbox.take().ok_or("the server is waiting for a message")?;
        Ok((conn, message))
    })?;
    if message.message_type != MessageType::Request {
        return Err("ipc: unexpected response message in sync connection".to_string());
    }
    // Not in a nested request: the one it interrupts may hold a lock that a timer's callback takes.
    if conn.depth() == 0 {
        tsrs_project::background::run_expired_timers();
    }
    let (message_type, payload) = conn.request(&message.method, &message.payload);
    Ok(Message { message_type, method: message.method, payload })
}

fn with_reactor<R>(f: impl FnOnce(&mut Reactor) -> Result<R, String>) -> Result<R, String> {
    REACTOR.with_borrow_mut(|reactor| {
        f(reactor.as_mut().ok_or("no session: create_session must be called first")?)
    })
}

/// The first `first` and the next `second` bytes of the request buffer.
fn request_parts(first: usize, second: usize) -> Result<(Vec<u8>, Vec<u8>), String> {
    REQUEST.with_borrow(|request| {
        let end = first.checked_add(second).filter(|end| *end <= request.len());
        let end = end.ok_or("lengths exceed the request buffer")?;
        Ok((request[..first].to_vec(), request[first..end].to_vec()))
    })
}

fn set_response(bytes: Vec<u8>, method_len: usize) {
    RESPONSE.set(ResponseBuffer { bytes, method_len });
}

fn set_message(method: &str, payload: &[u8]) {
    set_response([method.as_bytes(), payload].concat(), method.len());
}

/// Reports an export's result: its status, with the error text or nothing in the response buffer.
fn finish(result: Result<(), String>) -> u32 {
    let (status, text) = match result {
        Ok(()) => (STATUS_OK, String::new()),
        Err(message) => (STATUS_FAILED, message),
    };
    set_response(text.into_bytes(), 0);
    status
}

// wasi-libc's reactor start function: it runs the module's constructors, once.
unsafe extern "C" {
    fn _initialize();
}

#[unsafe(no_mangle)]
pub extern "C" fn typescript_initialize() {
    // SAFETY: the host calls this once, before any other export, and does not call `_initialize` itself.
    unsafe { _initialize() };
    std::panic::set_hook(Box::new(|info| host::throw(&info.to_string())));
    // The one-thread rayon pool must exist before any other rayon use (tsrs_compiler::worker_pool).
    tsrs_compiler::worker_pool();
}

#[unsafe(no_mangle)]
pub extern "C" fn create_session(options_len: usize) -> u32 {
    finish((|| {
        if REACTOR.with_borrow(Option::is_some) {
            return Err("session already created".to_string());
        }
        let (options, _) = request_parts(options_len, 0)?;
        let options = serde_json::from_slice(&options)
            .map_err(|err| format!("invalid session options: {err}"))?;
        REACTOR.set(Some(Reactor::new(options)));
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub extern "C" fn start_session(callbacks_len: usize) -> u32 {
    finish((|| {
        let (callbacks, _) = request_parts(callbacks_len, 0)?;
        let callbacks: Vec<String> = serde_json::from_slice(&callbacks)
            .map_err(|err| format!("invalid callbacks: {err}"))?;
        with_reactor(|reactor| reactor.start(&callbacks))
    })())
}

#[unsafe(no_mangle)]
pub extern "C" fn close_session() {
    // Dropped outside the borrow: the session closes with its connection.
    drop(REACTOR.take());
}

#[unsafe(no_mangle)]
pub extern "C" fn get_request_buffer(size: usize) -> *mut u8 {
    REQUEST.with_borrow_mut(|request| {
        // One large file must not keep its size for the rest of the session.
        if request.capacity() > 1 << 20 && request.capacity() > size.saturating_mul(4) {
            request.clear();
            request.shrink_to(size);
        }
        request.resize(size, 0);
        request.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn send_message(message_type: u32, method_len: usize, payload_len: usize) -> u32 {
    finish((|| {
        let (method, payload) = request_parts(method_len, payload_len)?;
        let method = tsrs_core::utf8::from_utf8_lossy(&method).into_owned();
        let message_type = u8::try_from(message_type)
            .ok()
            .and_then(MessageType::from_u8)
            .ok_or_else(|| format!("unknown message type: {message_type}"))?;
        with_reactor(|reactor| reactor.send(Message { message_type, method, payload }))
    })())
}

#[unsafe(no_mangle)]
pub extern "C" fn receive_message() -> u32 {
    match receive() {
        Ok(message) => {
            set_message(&message.method, &message.payload);
            message.message_type as u32
        }
        Err(message) => finish(Err(message)),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn set_file(path_len: usize, content_len: usize) -> u32 {
    finish((|| {
        let (path, content) = request_parts(path_len, content_len)?;
        with_reactor(|reactor| reactor.files.write(&reactor.path(&path), content))
    })())
}

#[unsafe(no_mangle)]
pub extern "C" fn read_file(path_len: usize) -> u32 {
    let content = request_parts(path_len, 0)
        .and_then(|(path, _)| with_reactor(|reactor| Ok(reactor.files.read(&reactor.path(&path)))));
    match content {
        Ok(Some(content)) => {
            set_response(content, 0);
            STATUS_OK
        }
        Ok(None) => {
            set_response(Vec::new(), 0);
            STATUS_ABSENT
        }
        Err(message) => finish(Err(message)),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn remove_file(path_len: usize) -> u32 {
    finish((|| {
        let (path, _) = request_parts(path_len, 0)?;
        with_reactor(|reactor| reactor.files.remove(&reactor.path(&path)))
    })())
}

#[unsafe(no_mangle)]
pub extern "C" fn response_ptr() -> *const u8 {
    RESPONSE.with_borrow(|response| response.bytes.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn response_len() -> usize {
    RESPONSE.with_borrow(|response| response.bytes.len())
}

#[unsafe(no_mangle)]
pub extern "C" fn response_method_len() -> usize {
    RESPONSE.with_borrow(|response| response.method_len)
}
