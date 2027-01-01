// Port of the ipc.Handler / ipc.Conn interfaces (tsc/internal/ipc/conn.go) as the contract between
// this transport crate and the API session (owned by the integration lead).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::message::{ApiError, Response, TransportError};

type AfterCancel = Box<dyn FnOnce() + Send>;

/// A token's `after_cancel` callbacks, with the id of each (for `AfterCancelStop`).
#[derive(Default)]
struct AfterList {
    next_id: u64,
    funcs: Vec<(u64, AfterCancel)>,
}

/// Cancellation shared by every request on one connection.
///
/// It is set when the connection's Run loop exits (EOF, protocol error, or a fatal write error), mirroring
/// the cancelled handler context in ipc.AsyncConn.Run. Long-running handlers should poll it between units of
/// work.
#[derive(Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
    /// Go's parent context: cancelling it cancels this token, but not the other way round.
    parent: Option<Arc<CancellationToken>>,
    /// `after_cancel` callbacks, run by `cancel` (the flag is set under this lock).
    after: Arc<Mutex<AfterList>>,
}

impl std::fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellationToken").field("cancelled", &self.is_cancelled()).finish()
    }
}

impl CancellationToken {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// context.WithCancel(parent): cancelling the parent cancels the child too (running the child's callbacks).
    #[must_use]
    pub(crate) fn child(self) -> Self {
        let child = CancellationToken { parent: Some(Arc::new(self)), ..Self::default() };
        // Weak references, so that the parent's callback list does not keep the child alive.
        let (cancelled, after) = (Arc::downgrade(&child.cancelled), Arc::downgrade(&child.after));
        let _ = child.parent.as_ref().unwrap().after_cancel(move || {
            if let (Some(cancelled), Some(after)) = (cancelled.upgrade(), after.upgrade()) {
                cancel_token(&cancelled, &after);
            }
        });
        child
    }

    pub fn cancel(&self) {
        cancel_token(&self.cancelled, &self.after);
    }

    /// Go `context.AfterFunc(ctx, f)` for this token: `f` runs once the token is cancelled, directly or through its
    /// parent (at once if it already was), on the cancelling thread, so it must not block. The returned handle's
    /// `stop` unregisters it, as Go's stop function does.
    pub fn after_cancel(&self, f: impl FnOnce() + Send + 'static) -> AfterCancelStop {
        let mut after = self.after.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.cancelled.load(Ordering::SeqCst) {
            drop(after);
            f();
            return AfterCancelStop { after: Weak::new(), id: 0 };
        }
        after.next_id += 1;
        let id = after.next_id;
        after.funcs.push((id, Box::new(f)));
        AfterCancelStop { after: Arc::downgrade(&self.after), id }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
            || self.parent.as_ref().is_some_and(|p| p.is_cancelled())
    }
}

fn cancel_token(cancelled: &AtomicBool, after: &Mutex<AfterList>) {
    let funcs = {
        let mut after = after.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        cancelled.store(true, Ordering::SeqCst);
        std::mem::take(&mut after.funcs)
    };
    for (_, f) in funcs {
        f();
    }
}

/// Go's stop function for a `CancellationToken::after_cancel` callback.
pub struct AfterCancelStop {
    after: Weak<Mutex<AfterList>>,
    id: u64,
}

impl AfterCancelStop {
    /// Unregisters the callback; reports whether it had not run yet.
    pub fn stop(&self) -> bool {
        let Some(after) = self.after.upgrade() else {
            return false;
        };
        let mut after = after.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = after.funcs.len();
        after.funcs.retain(|(id, _)| *id != self.id);
        after.funcs.len() != before
    }
}

/// Per-request context passed to the handler.
#[derive(Clone, Debug)]
pub struct RequestContext {
    pub cancel: CancellationToken,
    /// 0 for a request read by the main loop. In sync (`MessagePack`) mode a client may issue an API request
    /// from inside a filesystem callback; that nested request is handled on the thread that is blocked in
    /// `Caller::call`, with depth >= 1. A handler that holds a non-reentrant resource (e.g. an exclusive
    /// checker lease) across a callback must reject nested requests that need the same resource instead of
    /// blocking on it.
    pub depth: u32,
    /// Connection-wide callback state (how many requests are blocked on the client).
    pub(crate) callbacks: std::sync::Arc<crate::reentrancy::CallbackState>,
    /// This request's own re-entrancy state (attributed client calls, what it waits for).
    pub(crate) state: std::sync::Arc<crate::reentrancy::RequestState>,
}

/// The API session. Implementations must be thread-safe: the async connection runs each request on
/// its own thread (ipc.AsyncConn spawns a goroutine per request).
pub trait Handler: Send + Sync + 'static {
    /// `params` is the raw request payload: JSON text, or empty when the client sent no params (JSON-RPC
    /// `params` omitted / `MessagePack` empty bin). Return `Response::Binary` only for raw binary results
    /// (source-file responses when binary responses are enabled, and `echo`).
    fn handle_request(
        &self,
        cx: &RequestContext,
        method: &str,
        params: &[u8],
    ) -> Result<Response, ApiError>;

    /// Notifications are accepted and ignored by the pinned session (Session.HandleNotification).
    fn handle_notification(&self, _cx: &RequestContext, _method: &str, _params: &[u8]) {}
}

impl<T: Handler + ?Sized> Handler for Arc<T> {
    fn handle_request(
        &self,
        cx: &RequestContext,
        method: &str,
        params: &[u8],
    ) -> Result<Response, ApiError> {
        (**self).handle_request(cx, method, params)
    }

    fn handle_notification(&self, cx: &RequestContext, method: &str, params: &[u8]) {
        (**self).handle_notification(cx, method, params);
    }
}

/// Server-to-client calls (ipc.Conn.Call / Notify).
///
/// Obtained from a connection before it runs and safe to use from any thread while a request is in flight.
/// Calls never hold a lock that the connection's handler dispatch needs, so a client callback may issue
/// nested API requests.
pub trait Caller: Send + Sync {
    /// Sends `method` with JSON `params` (None = Go nil, marshalled as `null` / omitted) and blocks
    /// until the client answers. Returns the raw result payload (JSON text).
    fn call(&self, method: &str, params: Option<&[u8]>) -> Result<Vec<u8>, TransportError>;

    fn notify(&self, method: &str, params: Option<&[u8]>) -> Result<(), TransportError>;
}

/// Renders a caught panic payload the way ipc.handleRequest does (`panic: <value>\n<stack>`).
pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    let value = if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    };
    // Go appends debug.Stack(); a backtrace taken here would show the catch site, not the panic
    // site, so only the value is reported (the default panic hook already wrote it to stderr).
    format!("panic: {value}")
}
