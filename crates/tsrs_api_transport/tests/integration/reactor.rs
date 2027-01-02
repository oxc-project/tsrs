//! `ReactorConn`: requests, client callbacks answered on the same stack, and the requests those callbacks make.

use std::cell::RefCell;
use std::sync::Arc;

use tsrs_api_transport::{
    ApiError, Caller, Handler, MessageType, ReactorConn, RequestContext, Response, ResponseError,
    TransportError,
};

struct Server(Arc<dyn Caller>);

impl Handler for Server {
    fn handle_request(
        &self,
        cx: &RequestContext,
        method: &str,
        params: &[u8],
    ) -> Result<Response, ApiError> {
        match method {
            "depth" => Ok(Response::Binary(cx.depth.to_string().into_bytes())),
            "invalid" => Ok(Response::Json(b"{".to_vec())),
            "panic" => panic!("boom"),
            _ => {
                let reply = self.0.call(method, Some(params));
                reply.map(Response::Binary).map_err(|e| ApiError::internal(e.to_string()))
            }
        }
    }
}

thread_local! {
    static CONN: RefCell<Option<Arc<ReactorConn>>> = const { RefCell::new(None) };
}

fn request(method: &str, params: &str) -> (MessageType, String) {
    let conn = CONN.with_borrow(Clone::clone).unwrap();
    let (message_type, payload) = conn.request(method, params.as_bytes());
    (message_type, String::from_utf8(payload).unwrap())
}

/// The client: "nest" asks the server for its depth from inside the callback, anything else fails.
fn client(method: &str, params: &[u8]) -> Result<Vec<u8>, TransportError> {
    match method {
        "nest" if params == b"2" => Ok(request("nest", "1").1.into_bytes()),
        "nest" => Ok(request("depth", "").1.into_bytes()),
        _ => Err(TransportError::Remote(ResponseError::internal("no such callback"))),
    }
}

#[test]
fn answers_requests_and_nested_requests() {
    let conn = ReactorConn::new(client, true, |caller| Arc::new(Server(caller)));
    CONN.set(Some(Arc::new(conn)));

    assert_eq!(request("depth", ""), (MessageType::Response, "0".to_string()));
    assert_eq!(request("nest", "1"), (MessageType::Response, "1".to_string()));
    assert_eq!(request("nest", "2"), (MessageType::Response, "2".to_string()));
    let (message_type, message) = request("missing", "");
    assert_eq!(message_type, MessageType::Error);
    assert_eq!(message, "ipc: remote error [-32603]: no such callback");
    assert_eq!(request("panic", ""), (MessageType::Error, "panic: boom".to_string()));
    assert_eq!(request("invalid", "").0, MessageType::Error);
    // Every request above and the 3 nested ones; the timing requests themselves are not counted.
    assert!(request("getServerTiming", "").1.contains("\"requestCount\":9"));
    assert_eq!(request("resetServerTiming", ""), (MessageType::Response, "null".to_string()));
    assert!(request("getServerTiming", "").1.contains("\"requestCount\":0"));
}
