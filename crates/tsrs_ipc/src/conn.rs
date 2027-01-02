use tsrs_core::context::Context;
use tsrs_core::json::{Decoded, Value};

use crate::Error;

// conn.go:11
// The text of ErrConnClosed; an error that wraps it tests true for `is(ErrorTag::ConnClosed)`.
pub const ERR_CONN_CLOSED: &str = "ipc: connection closed";

// conn.go:16
// Handler processes incoming API requests and notifications.
// Go passes each call a context that is canceled when Run exits; the port has no handler context. A None `params`
// is a message without params (Go: an empty json.Value).
pub trait Handler: Send + Sync {
    // conn.go:18
    // HandleRequest handles an incoming request and returns a result or error.
    // Go's nil result is Value::Null.
    fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value, Error>;
    // conn.go:20
    // HandleNotification handles an incoming notification.
    fn handle_notification(&self, method: &str, params: Option<&Value>) -> Result<(), Error>;
}

// conn.go:24
// Conn represents a bidirectional connection for API communication.
// Go's Run and Notify also take a context; the port's take none (Go's Run only checks it between messages, and the
// content mapper host closes its connections explicitly; Go's Notify does not use it).
pub trait Conn: Send + Sync {
    // conn.go:27
    // Run starts processing messages on the connection.
    // It blocks until the connection ends and its handlers have returned: Ok when the stream ended (EOF) and every
    // response was written; else the read error and the first failure to write a response, as Go's errors.Join.
    fn run(&self) -> Result<(), Error>;

    // conn.go:30
    // Call sends a request to the client and waits for a response.
    // The result is None when the response has no "result" member (Go: an empty json.Value); it keeps the number
    // literals that Go's raw json.Value keeps and typed decoding checks (`Decoded::lexemes`). When ctx is canceled or
    // passes its deadline first, it stops waiting with ctx.Err(), which tests true for `is(ErrorTag::Canceled)` or
    // `is(ErrorTag::DeadlineExceeded)`. Writing the request does not wait for ctx, as in Go.
    fn call(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<&Value>,
    ) -> Result<Option<Decoded>, Error>;

    // conn.go:33
    // Notify sends a notification to the client (no response expected).
    fn notify(&self, method: &str, params: Option<&Value>) -> Result<(), Error>;
}
