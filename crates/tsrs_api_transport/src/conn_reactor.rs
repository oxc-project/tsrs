// The connection of an in-process server: tsc/internal/api/wasmreactor/reactor.go for a host without threads.
//
// Go runs the server on a goroutine, which stays parked in `Call` while the client answers a callback. Here the
// request keeps the caller's stack, so the client must answer before its `call` returns. A request it makes from
// there runs nested on the same stack.

use std::sync::Arc;

use crate::conn_sync::run_request;
use crate::handler::{Caller, CancellationToken, Handler, RequestContext};
use crate::message::{ResponseError, TransportError};
use crate::msgpack::MessageType;
use crate::reentrancy::CallbackState;
use crate::timing::TimingCollector;

/// Asks the client to run a callback: method and JSON params in, the raw result out.
pub type ClientCall = fn(&str, &[u8]) -> Result<Vec<u8>, TransportError>;

pub struct ReactorConn {
    handler: Arc<dyn Handler>,
    timing: Option<TimingCollector>,
    cancel: CancellationToken,
    callbacks: Arc<CallbackState>,
}

impl ReactorConn {
    pub fn new(
        client: ClientCall,
        collect_timing: bool,
        make_handler: impl FnOnce(Arc<dyn Caller>) -> Arc<dyn Handler>,
    ) -> ReactorConn {
        let callbacks = Arc::new(CallbackState::new(true, crate::reentrancy::DEFAULT_ASYNC_GRACE));
        let caller = Arc::new(ReactorCaller { client, callbacks: Arc::clone(&callbacks) });
        ReactorConn {
            handler: make_handler(caller),
            timing: collect_timing.then(TimingCollector::default),
            cancel: CancellationToken::new(),
            callbacks,
        }
    }

    /// How many client callbacks are running: a request made now is nested in that many others.
    pub fn depth(&self) -> u32 {
        self.callbacks.waiting_on_client() as u32
    }

    /// Runs one request to its end: the type and payload of the reply tuple.
    pub fn request(&self, method: &str, params: &[u8]) -> (MessageType, Vec<u8>) {
        let cx = RequestContext {
            cancel: self.cancel.clone(),
            depth: self.depth(),
            callbacks: Arc::clone(&self.callbacks),
            state: Arc::default(),
        };
        let result = run_request(&*self.handler, self.timing.as_ref(), &cx, method, params)
            .and_then(|response| response.into_payload().map_err(ResponseError::internal));
        match result {
            Ok(payload) => (MessageType::Response, payload),
            Err(err) => (MessageType::Error, err.message.into_bytes()),
        }
    }
}

struct ReactorCaller {
    client: ClientCall,
    callbacks: Arc<CallbackState>,
}

impl Caller for ReactorCaller {
    fn call(&self, method: &str, params: Option<&[u8]>) -> Result<Vec<u8>, TransportError> {
        let _waiting = self.callbacks.enter();
        (self.client)(method, params.unwrap_or(b"null"))
    }

    /// The protocol does not distinguish notifications from calls, and the client answers every call.
    fn notify(&self, method: &str, params: Option<&[u8]>) -> Result<(), TransportError> {
        self.call(method, params).map(drop)
    }
}
