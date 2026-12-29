// Adapters between the core session and the wire runtime (crates/tsrs_api_transport). Go's `api.Session`
// implements `ipc.Handler` and calls back through its `ipc.Conn`; the two crates keep their own handler
// types, so these adapt one to the other for every server that runs a session: `tsrs --api` and the
// language server's API sessions.

use std::sync::Arc;

use tsrs_api_transport as transport;

use crate::handler::{ApiError, ApiResult, ClientConn, Handler as _};
use crate::session::{Server, Session, SessionOptions};

type Reply = Result<transport::Response, transport::ApiError>;
struct Invocation {
    cx: transport::RequestContext,
    scope: Option<transport::RequestScope>,
    method: String,
    params: Vec<u8>,
    notification: bool,
}

/// Serves a session's requests on a transport connection and closes the session when the connection is
/// dropped (contract: `crates/tsrs_api_transport/README.md`).
pub struct SessionHandler(tsrs_core::scoped::Endpoint<Invocation, Reply>);
impl SessionHandler {
    /// Own a wire session on the connection. The transport already runs
    /// requests on its own handler threads and provides the cancellation
    /// and reentrancy context for each one.
    pub fn standalone(
        options: SessionOptions,
        connection: Arc<dyn ClientConn>,
    ) -> impl transport::Handler {
        let server = Server::new(options);
        server.with_session(|session| session.set_connection(connection));
        Adapter::Owned(server)
    }

    pub fn new(session: Arc<Session<'_>>) -> Self {
        let workers = session.snapshot_host.db.workers.clone();
        Self::scoped(&workers, Adapter::Borrowed(session))
    }
    pub fn scoped<'db>(
        workers: &tsrs_core::scoped::Workers<'db>,
        handler: impl transport::Handler + 'db,
    ) -> Self {
        Self(workers.service(move |req: Invocation| {
            let run = || {
                if req.notification {
                    handler.handle_notification(&req.cx, &req.method, &req.params);
                    Ok(transport::Response::null())
                } else {
                    handler.handle_request(&req.cx, &req.method, &req.params)
                }
            };
            if let Some(scope) = &req.scope { scope.enter(run) } else { run() }
        }))
    }
    fn invoke(
        &self,
        cx: &transport::RequestContext,
        method: &str,
        params: &[u8],
        notification: bool,
    ) -> Reply {
        self.0
            .call(Invocation {
                cx: cx.clone(),
                scope: transport::RequestScope::current(),
                method: method.to_string(),
                params: params.to_vec(),
                notification,
            })
            .map_err(|_| transport::ApiError::internal("session request stopped"))?
    }
}
impl transport::Handler for SessionHandler {
    fn handle_request(&self, cx: &transport::RequestContext, method: &str, params: &[u8]) -> Reply {
        self.invoke(cx, method, params, false)
    }
    fn handle_notification(&self, cx: &transport::RequestContext, method: &str, params: &[u8]) {
        let _ = self.invoke(cx, method, params, true);
    }
}

enum Adapter<'db> {
    Borrowed(Arc<Session<'db>>),
    Owned(Server),
}

impl Adapter<'_> {
    fn with_session<R>(&self, f: impl for<'db> FnOnce(&Session<'db>) -> R) -> R {
        match self {
            Self::Borrowed(session) => f(session),
            Self::Owned(server) => server.with_session(f),
        }
    }
}

impl transport::Handler for Adapter<'_> {
    fn handle_request(
        &self,
        cx: &transport::RequestContext,
        method: &str,
        params: &[u8],
    ) -> Result<transport::Response, transport::ApiError> {
        // Go hands each handler the request's context, which the connection's cancellation (its end, or the server's
        // shutdown) cancels.
        let (ctx, cancel) = tsrs_core::context::Context::background().with_cancel();
        let registration = cx.cancel.after_cancel(move || cancel.call());
        let result = crate::session::with_request_context(&ctx, || {
            self.with_session(|session| session.handle_nested_request(method, params, cx.depth))
        });
        registration.stop();
        // Go: errors are CodeInternalError with err.Error().
        match result {
            // `echo` returns the client's bytes and `batchRequests` can embed an `echo` result: the transport
            // validates those as Go's json.Marshal does. Every other JSON result is `json::marshal` output.
            Ok(crate::Response::Json(s)) if matches!(method, "echo" | "batchRequests") => {
                Ok(transport::Response::Json(s.into_bytes()))
            }
            Ok(crate::Response::Json(s)) => Ok(transport::Response::ValidJson(s.into_bytes())),
            Ok(crate::Response::Binary(b)) => Ok(transport::Response::Binary(b)),
            Err(e) => Err(transport::ApiError::internal(e.to_string())),
        }
    }

    fn handle_notification(&self, _cx: &transport::RequestContext, method: &str, params: &[u8]) {
        let _ = self.with_session(|session| session.handle_notification(method, params));
    }
}

impl Drop for Adapter<'_> {
    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "Session::close fixes the graph lifetime, while with_session requires a closure valid for any graph"
    )]
    fn drop(&mut self) {
        self.with_session(|session| session.close());
    }
}

/// The session's client connection (Go `Session.conn`) over a transport caller.
pub struct ClientConnAdapter(pub Arc<dyn transport::Caller>);

impl ClientConn for ClientConnAdapter {
    fn call(&self, method: &str, params: &str) -> ApiResult<String> {
        let raw = self
            .0
            .call(method, Some(params.as_bytes()))
            .map_err(|e| ApiError::internal(e.to_string()))?;
        tsrs_core::utf8::into_string(raw).map_err(|e| ApiError::internal(e.to_string()))
    }
}
