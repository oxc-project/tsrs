use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::windows::io::AsHandle;

use tsrs_api_transport::transport::pipe_os::*;
use win_authorization_sys::{ObjectType, SecurityInformation, get_security_info};

#[test]
fn private_pipe_accepts_current_user_with_one_protected_ace() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock is after epoch")
        .as_nanos();
    let listener = PipeListener::bind_private(&format!("tsrs-api-{nonce}-{}", std::process::id()))
        .expect("bind private pipe");
    assert!(listener.path().to_string_lossy().starts_with(r"\\.\pipe\"));
    assert!(PipeListener::bind(listener.path()).is_err(), "the pipe name cannot be rebound");

    let actual = {
        let guard = listener.pipe.lock().expect("listener lock");
        let pipe = guard.as_ref().expect("listener owns first instance");
        // Query the live kernel object independently of the descriptor passed at bind.
        get_security_info(pipe.as_handle(), ObjectType::FILE, SecurityInformation::DACL)
            .expect("query pipe access")
            .to_sddl(SecurityInformation::DACL)
            .expect("serialize pipe access")
            .to_string_lossy()
    };
    let expected_descriptor = private_security_descriptor().expect("current-user DACL");
    let expected = expected_descriptor
        .to_sddl(SecurityInformation::DACL)
        .expect("serialize current-user DACL")
        .to_string_lossy();
    // Windows can expand generic-all access to file-all access on a named-pipe handle.
    let normalize_access = |sddl: &str| sddl.replace(";;FA;;;", ";;GA;;;");
    assert_eq!(
        normalize_access(&actual),
        normalize_access(&expected),
        "pipe DACL: {actual}; generated DACL: {expected}"
    );
    assert!(actual.starts_with("D:P("), "DACL must be protected: {actual}");
    assert_eq!(actual.matches('(').count(), 1, "expected one access-control entry: {actual}");

    let path = listener.path().to_path_buf();
    let server = std::thread::spawn(move || {
        let mut stream = listener.accept().expect("accept current-user client");
        let mut request = [0; 4];
        stream.reader.read_exact(&mut request).expect("read request");
        assert_eq!(&request, b"ping");
        stream.writer.write_all(b"pong").expect("write response");
    });
    let mut client =
        OpenOptions::new().read(true).write(true).open(path).expect("current user can connect");
    client.write_all(b"ping").expect("write request");
    let mut response = [0; 4];
    client.read_exact(&mut response).expect("read response");
    assert_eq!(&response, b"pong");
    server.join().expect("server thread");
}

#[test]
fn closing_a_pipe_wakes_its_reader_with_the_client_still_connected() {
    use std::sync::mpsc;
    use std::time::Duration;

    let listener =
        PipeListener::bind_private(&format!("tsrs-cancel-{}", std::process::id())).unwrap();
    let client = OpenOptions::new().read(true).write(true).open(listener.path()).unwrap();
    let mut stream = listener.accept().unwrap();
    let close = stream.closer.take().unwrap();
    let (ready, started) = mpsc::sync_channel(0);
    let (done, result) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        ready.send(()).unwrap();
        let read = stream.reader.read(&mut [0u8; 1]);
        let _ = done.send(read);
    });
    started.recv().unwrap();
    // No data or peer shutdown is available to finish the read.
    assert!(matches!(
        result.recv_timeout(Duration::from_millis(40)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    let closer = std::thread::spawn(close);
    let read = result
        .recv_timeout(Duration::from_secs(5))
        .expect("local cancellation must wake a blocked reader");
    assert!(matches!(read, Ok(0) | Err(_)));
    closer.join().unwrap();
    reader.join().unwrap();
    drop(client);
}
