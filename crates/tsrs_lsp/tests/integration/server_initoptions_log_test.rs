use std::time::Duration;

use tsrs_lsproto as lsproto;

use crate::lsptestutil::{acknowledge_registrations, new_lsp_client, test_server_options};

// A client without workspace/configuration support sends its preferences in initializationOptions, and the server
// logs them with Go's `%+v` (RequestConfiguration in server.go), which writes a float64 in exponent form from 1e+06
// up and below 1e-04. The expected line is what the pinned tsgo logs for the same initialize request.
#[test]
fn test_initialization_preferences_log_formats_numbers_like_go() {
    tsrs_compiler::with_session(|db| {
        let (client, close_client) = new_lsp_client(
            db,
            test_server_options("/src", &[("/src/tsconfig.json", "{}")]),
            Some(acknowledge_registrations()),
        );
        let (tx, rx) = std::sync::mpsc::sync_channel::<String>(1);
        *client.on_server_notification.lock().unwrap() =
            Some(Box::new(move |req: &lsproto::RequestMessage| {
                if req.method == lsproto::WINDOW_LOG_MESSAGE_INFO.method
                    && let Ok(params) = req.unmarshal_params::<lsproto::LogMessageParams>()
                    && params.message.starts_with("received formatting options from initialization")
                {
                    let _ = tx.try_send(params.message);
                }
            }));

        let msg = client.send_raw_request(
        lsproto::Method::INITIALIZE,
        r#"{"processId":null,"rootUri":null,"capabilities":{},"initializationOptions":{"userPreferences":{
            "million":1000000,"fraction":1500000.5,"below":123456,"small":0.00001,"half":0.5,"negativeZero":-0,
            "list":[1e21,100000,-2500000],"nested":{"big":12345678901234567890}}}}"#,
    );
        assert!(msg.error.is_none(), "initialize failed: {:?}", msg.error);
        client.send_notification(lsproto::INITIALIZED_INFO, lsproto::InitializedParams::default());

        let message = rx.recv_timeout(Duration::from_secs(60));
        let _ = close_client.close();
        let message = message.expect("no initialization preferences log");
        assert_eq!(
            message,
            "received formatting options from initialization: map[string]interface {}\n\
         map[below:123456 fraction:1.5000005e+06 half:0.5 list:[1e+21 100000 -2.5e+06] million:1e+06 \
         negativeZero:-0 nested:map[big:1.2345678901234567e+19] small:1e-05]"
        );
    });
}
