// The two imports beside WASI (npm/sdk/patches/wasm-*.patch adds the JavaScript half to upstream's client).

use tsrs_api_transport::{MessageType, ResponseError, TransportError};

#[link(wasm_import_module = "tsrs_host")]
unsafe extern "C" {
    /// Runs the callback that the response buffer names (method and payload, as for a received message). The client
    /// has sent its reply when this returns.
    fn call_client();
    /// Throws the UTF-8 text as a JavaScript error, which unwinds the module's frames without running them.
    fn panic(message: *const u8, len: usize) -> !;
}

/// `Call`: runs one client callback.
pub fn call(method: &str, params: &[u8]) -> Result<Vec<u8>, TransportError> {
    super::set_message(method, params);
    // SAFETY: the import takes no arguments; it re-enters the exports, and no borrow of their state is held here.
    unsafe { call_client() };
    let reply = super::with_reactor(|reactor| Ok(reactor.inbox.take()));
    match reply.ok().flatten() {
        Some(reply) if reply.message_type == MessageType::CallResponse => Ok(reply.payload),
        Some(reply) if reply.message_type == MessageType::CallError => {
            let message = tsrs_core::utf8::from_utf8_lossy(&reply.payload).into_owned();
            Err(TransportError::Remote(ResponseError::internal(message)))
        }
        _ => Err(TransportError::Closed(Some(format!("no response to {method:?}")))),
    }
}

pub fn throw(message: &str) -> ! {
    // SAFETY: the host reads `message.len()` bytes at `message.as_ptr()` before it throws.
    unsafe { panic(message.as_ptr(), message.len()) }
}
