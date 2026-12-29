// Port of tsc/internal/ipc/transport.go and the connection setup in tsc/internal/api/server.go.
// Run on stdio or a private Unix socket directory / Windows named pipe (`--pipe <path>`),
// MessagePack + SyncConn by default, JSON-RPC + AsyncConn with `--async`.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::conn_async::AsyncConn;
use crate::conn_sync::{ConnOptions, SyncConn};
use crate::handler::{Caller, CancellationToken, Handler};
use crate::jsonrpc::{FrameReader, FrameWriter};
use crate::message::Message;
use crate::message::{DEFAULT_MAX_FRAME_BYTES, TransportError};
use crate::msgpack::{MessagePackReader, MessagePackWriter};
use crate::protocol::{ProtocolReader, WireProtocol};

#[cfg(unix)]
#[path = "transport_unix.rs"]
pub mod pipe_os;
#[cfg(windows)]
#[expect(unsafe_code, reason = "creates and secures native Windows pipes")]
#[path = "transport_windows.rs"]
pub mod pipe_os;
#[cfg(not(any(unix, windows)))]
mod pipe_os {
    use std::io;
    use std::path::{Path, PathBuf};

    pub(super) struct PipeListener {
        path: PathBuf,
    }

    impl PipeListener {
        pub(super) fn bind(path: &Path) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "--pipe {}: pipe transport is not supported on this platform",
                    path.display()
                ),
            ))
        }

        pub(super) fn bind_private(name: &str) -> io::Result<Self> {
            Self::bind(Path::new(name))
        }

        pub(super) fn path(&self) -> &Path {
            &self.path
        }

        pub(super) fn accept(&self) -> io::Result<super::Stream> {
            unreachable!("PipeListener cannot be bound on this platform")
        }
    }
}

/// One accepted bidirectional stream.
pub struct Stream {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Shuts the stream down: a blocked reader wakes (sockets, pipes) and later writes fail.
    pub closer: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Stream {
    /// `StdioTransport`. Stdout is the wire: nothing else in the process may write to it. Its Close closes stdin and
    /// stdout; here closing makes later writes fail, and the connection's reads end through `CancellableReader`.
    fn stdio() -> Stream {
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        Stream {
            reader: Box::new(std::io::stdin()),
            writer: Box::new(StdoutWire { closed: Arc::clone(&closed) }),
            closer: Some(Box::new(move || {
                // Read by `StdoutWire::check_open`: a later write fails; nothing else is ordered by the flag.
                closed.store(true, std::sync::atomic::Ordering::Release);
            })),
        }
    }
}

/// Stdout once the stdio transport may be closed: a write after the close fails, as one to Go's closed `os.Stdout`.
struct StdoutWire {
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl StdoutWire {
    fn check_open(&self) -> std::io::Result<()> {
        // Set by the stream's closer (`Stream::stdio`).
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "write /dev/stdout: file already closed",
            ));
        }
        Ok(())
    }
}

impl Write for StdoutWire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.check_open()?;
        std::io::stdout().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.check_open()?;
        std::io::stdout().flush()
    }
}

/// `PipeTransport`: listens on a private Unix socket or Windows named pipe and accepts one connection.
pub struct PipeListener {
    inner: pipe_os::PipeListener,
}

impl PipeListener {
    pub fn bind(path: &Path) -> std::io::Result<PipeListener> {
        pipe_os::PipeListener::bind(path).map(|inner| PipeListener { inner })
    }

    /// Creates a private socket path in the system temporary directory on Unix, or a named pipe
    /// under `\\.\pipe\` on Windows.
    pub fn bind_private(name: &str) -> std::io::Result<PipeListener> {
        pipe_os::PipeListener::bind_private(name).map(|inner| PipeListener { inner })
    }

    pub fn path(&self) -> &Path {
        self.inner.path()
    }

    pub fn accept(&self) -> std::io::Result<Stream> {
        self.inner.accept()
    }
}

/// A caller slot filled once the connection exists (Go: `SetConnection` after Accept), so the session and
/// callback filesystem can be built before the connection that owns them.
#[derive(Default)]
pub struct LateCaller(OnceLock<Arc<dyn Caller>>);

impl LateCaller {
    pub fn new() -> Arc<LateCaller> {
        Arc::new(LateCaller::default())
    }

    pub fn set(&self, caller: Arc<dyn Caller>) {
        let _ = self.0.set(caller);
    }
}

impl Caller for LateCaller {
    fn call(&self, method: &str, params: Option<&[u8]>) -> Result<Vec<u8>, TransportError> {
        match self.0.get() {
            Some(c) => c.call(method, params),
            None => {
                Err(TransportError::Closed(Some(format!("{method} called before connection set"))))
            }
        }
    }

    fn notify(&self, method: &str, params: Option<&[u8]>) -> Result<(), TransportError> {
        match self.0.get() {
            Some(c) => c.notify(method, params),
            None => {
                Err(TransportError::Closed(Some(format!("{method} called before connection set"))))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct ServeOptions {
    protocol: WireProtocol,
    pub collect_timing: bool,
    max_frame_bytes: u64,
    /// See `ConnOptions::reentrancy_grace`.
    reentrancy_grace: std::time::Duration,
    /// See `ConnOptions::shutdown`. The CLI cancels it on SIGINT/SIGTERM (Go signal.NotifyContext).
    pub shutdown: CancellationToken,
}

impl ServeOptions {
    /// `--api` (sync, `MessagePack`) or `--api --async` (JSON-RPC).
    pub fn new(is_async: bool) -> ServeOptions {
        ServeOptions {
            protocol: if is_async { WireProtocol::JsonRpc } else { WireProtocol::MessagePack },
            collect_timing: false,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            reentrancy_grace: crate::reentrancy::DEFAULT_ASYNC_GRACE,
            shutdown: CancellationToken::new(),
        }
    }
}

/// A connection ready to run.
pub enum Connection {
    Sync(Arc<SyncConn>),
    Async(Arc<AsyncConn>),
}

impl Connection {
    /// Builds the protocol + connection for `stream` (server.go Run), and points `late` at it.
    pub fn new(
        stream: Stream,
        handler: Arc<dyn Handler>,
        options: ServeOptions,
        late: Option<&LateCaller>,
    ) -> Connection {
        let conn_options = ConnOptions {
            collect_timing: options.collect_timing,
            reentrancy_grace: options.reentrancy_grace,
            shutdown: options.shutdown,
        };
        let shutdown = conn_options.shutdown.clone();
        let conn = match options.protocol {
            WireProtocol::MessagePack => Connection::Sync(SyncConn::new(
                CancellableReader::wrap(
                    &shutdown,
                    Box::new(MessagePackReader::with_limit(stream.reader, options.max_frame_bytes)),
                ),
                Box::new(MessagePackWriter::new(stream.writer)),
                handler,
                conn_options,
            )),
            WireProtocol::JsonRpc => Connection::Async(AsyncConn::new(
                CancellableReader::wrap(
                    &shutdown,
                    Box::new(FrameReader::with_limit(stream.reader, options.max_frame_bytes)),
                ),
                Box::new(FrameWriter::new(stream.writer)),
                handler,
                conn_options,
                stream.closer,
            )),
        };
        if let Some(late) = late {
            late.set(conn.caller());
        }
        conn
    }

    pub fn caller(&self) -> Arc<dyn Caller> {
        match self {
            Connection::Sync(c) => c.caller(),
            Connection::Async(c) => c.caller(),
        }
    }

    /// Blocks until the client disconnects (Ok) or the connection fails.
    pub fn run(&self) -> Result<(), TransportError> {
        match self {
            Connection::Sync(c) => c.run(),
            Connection::Async(c) => c.run(),
        }
    }
}

/// Convenience for the CLI: accept on stdio or `pipe_path`, then run until the client disconnects.
///
/// It also stops once `options.shutdown` is cancelled. `make_handler` receives the caller for filesystem callbacks
/// before the connection exists.
pub fn serve(
    pipe_path: Option<&Path>,
    options: ServeOptions,
    make_handler: impl FnOnce(Arc<dyn Caller>) -> Arc<dyn Handler>,
) -> Result<(), TransportError> {
    let late = LateCaller::new();
    let handler = make_handler(Arc::<LateCaller>::clone(&late));
    let shutdown = options.shutdown.clone();
    let (_listener, mut stream) = match pipe_path {
        Some(path) => {
            let listener = PipeListener::bind(path).map_err(|e| {
                TransportError::Io(std::io::Error::new(
                    e.kind(),
                    format!("failed to create pipe transport: {e}"),
                ))
            })?;
            // Go closes the transport once the context is cancelled, so a blocked Accept returns; here a
            // connection of our own wakes it (a Unix socket or a Windows named pipe).
            let path = listener.path().to_path_buf();
            shutdown.after_cancel(move || wake_accept(&path));
            let stream = listener.accept().map_err(|e| {
                TransportError::Io(std::io::Error::new(
                    e.kind(),
                    format!("failed to accept connection: {e}"),
                ))
            });
            if shutdown.is_cancelled() {
                return Ok(());
            }
            (Some(listener), stream?)
        }
        None => (None, Stream::stdio()),
    };
    // Go closes the accepted connection once the context is cancelled, which wakes a blocked read.
    if let Some(closer) = stream.closer.take() {
        let closer: Arc<dyn Fn() + Send + Sync> = Arc::from(closer);
        let on_cancel = Arc::clone(&closer);
        shutdown.after_cancel(move || on_cancel());
        stream.closer = Some(Box::new(move || closer()));
    }
    let conn = Connection::new(stream, handler, options, Some(&late));
    let result = conn.run();
    // serverRunError: once the server context is cancelled, how the connection ended is not an error.
    if shutdown.is_cancelled() {
        return Ok(());
    }
    result
}

fn wake_accept(path: &Path) {
    #[cfg(unix)]
    let _ = std::os::unix::net::UnixStream::connect(path);
    #[cfg(windows)]
    let _ = std::fs::OpenOptions::new().read(true).write(true).open(path);
    #[cfg(not(any(unix, windows)))]
    let _ = path;
}

enum ReadEvent {
    Read(Result<Message, TransportError>),
    Cancelled,
}

/// server.go `cancellableProtocol`: stdin reads may remain blocked even after Close. Keep that read separate from
/// request handling so cancellation can finish handlers and close the session. Reads are demand-driven because
/// synchronous callbacks also read responses.
struct CancellableReader {
    shutdown: CancellationToken,
    requests: std::sync::mpsc::Sender<()>,
    results: std::sync::mpsc::Receiver<ReadEvent>,
}

impl CancellableReader {
    fn wrap(
        shutdown: &CancellationToken,
        mut protocol: Box<dyn ProtocolReader>,
    ) -> Box<dyn ProtocolReader> {
        let (requests, request_rx) = std::sync::mpsc::channel::<()>();
        let (result_tx, results) = std::sync::mpsc::channel();
        let cancelled = result_tx.clone();
        shutdown.after_cancel(move || {
            let _ = cancelled.send(ReadEvent::Cancelled);
        });
        std::thread::Builder::new()
            .name("api-reader".to_string())
            .spawn(move || {
                // Ends when the connection drops its reader (`requests` closes) or stops taking results.
                while request_rx.recv().is_ok() {
                    if result_tx.send(ReadEvent::Read(protocol.read_message())).is_err() {
                        return;
                    }
                }
            })
            .expect("failed to spawn the API reader thread");
        Box::new(CancellableReader { shutdown: shutdown.clone(), requests, results })
    }

    fn cancelled() -> TransportError {
        TransportError::Closed(Some("context canceled".to_string()))
    }
}

impl ProtocolReader for CancellableReader {
    fn read_message(&mut self) -> Result<Message, TransportError> {
        if self.shutdown.is_cancelled() || self.requests.send(()).is_err() {
            return Err(Self::cancelled());
        }
        match self.results.recv() {
            Ok(ReadEvent::Read(result)) => result,
            Ok(ReadEvent::Cancelled) | Err(_) => Err(Self::cancelled()),
        }
    }
}
