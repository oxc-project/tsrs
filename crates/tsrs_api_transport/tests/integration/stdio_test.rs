// transport.go StdioTransport: once the server is shut down, its Close closes stdout, so a response that is written
// later (a request that was still running) fails to write and never reaches the client. The child process serves
// the stdio transport; its one request shuts the server down and then returns a response.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tsrs_api_transport::{
    ApiError, CancellationToken, Handler, RequestContext, Response, ServeOptions, serve,
};

const CHILD_ENV: &str = "TSRS_STDIO_LATE_RESPONSE_CHILD";
const PAYLOAD: &str = "\"response written after shutdown\"";
const HANDLED: &str = "request handled";

struct ShutdownThenRespond {
    shutdown: CancellationToken,
}

impl Handler for ShutdownThenRespond {
    fn handle_request(
        &self,
        _cx: &RequestContext,
        _method: &str,
        _params: &[u8],
    ) -> Result<Response, ApiError> {
        // Straight to the process's stderr: the test harness captures only `eprintln!`.
        let _ = std::io::stderr().write_all(format!("{HANDLED}\n").as_bytes());
        self.shutdown.cancel();
        Ok(Response::Json(PAYLOAD.as_bytes().to_vec()))
    }
}

#[test]
fn stdio_writes_nothing_after_shutdown() {
    if std::env::var_os(CHILD_ENV).is_some() {
        let options = ServeOptions::new(false);
        let shutdown = options.shutdown.clone();
        serve(None, options, |_| Arc::new(ShutdownThenRespond { shutdown })).unwrap();
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "stdio_test::stdio_writes_nothing_after_shutdown", "--test-threads=1"])
        .env(CHILD_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // MessagePack request tuple: [1, "late", "{}"].
    stdin.write_all(b"\x93\x01\xc4\x04late\xc4\x02{}").unwrap();
    stdin.flush().unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("the server did not stop after shutdown");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(stdin);
    let mut stdout = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut stdout).unwrap();
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    let stdout = String::from_utf8_lossy(&stdout);
    assert!(status.success(), "{status:?}\n{stdout}\n{stderr}");
    assert!(stdout.contains(" 1 passed"), "the child ran no test:\n{stdout}");
    assert!(stderr.contains(HANDLED), "the child handled no request:\n{stderr}");
    assert!(!stdout.contains(PAYLOAD), "the response was written after shutdown:\n{stdout}");
}
