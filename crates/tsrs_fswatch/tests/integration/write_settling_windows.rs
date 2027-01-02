// `set_write_settling` (Windows): a save seen after its truncation and before its data does not fire the callbacks. It
// runs in its own process: the setting is process-wide, and the other tests run in parallel threads.
#![cfg(windows)]

use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use tsrs_fswatch::{Watch, default, set_write_settling};

#[test]
fn write_settling_windows() {
    if !crate::isolated::in_child("write_settling_windows::write_settling_windows") {
        return;
    }
    set_write_settling(true);
    let dir = std::env::temp_dir().join(format!("tsrs-fswatch-settle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.ts");
    std::fs::write(&file, "v0").unwrap();
    let (events, watch) = watch(&dir, &file);

    // An ordinary save is not delayed. (A quiet period before each case: the debounce fires at once after it.)
    quiet(&events);
    let start = Instant::now();
    std::fs::write(&file, "v1").unwrap();
    let (at, content) = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(content, "v1");
    assert!(
        at.duration_since(start) < Duration::from_millis(500),
        "{:?}",
        at.duration_since(start)
    );

    // A writer that truncates the file and writes it 300 ms later.
    quiet(&events);
    std::fs::write(&file, "").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(events.try_recv().is_err(), "fired while the file was empty");
    let start = Instant::now();
    std::fs::write(&file, "v2").unwrap();
    let (at, content) = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(content, "v2");
    assert!(
        at.duration_since(start) < Duration::from_millis(500),
        "{:?}",
        at.duration_since(start)
    );

    // A file that stays empty is reported once the hold times out (`settleIdleTime`, 1 s).
    quiet(&events);
    let start = Instant::now();
    std::fs::write(&file, "").unwrap();
    let (at, content) = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(content, "");
    let waited = at.duration_since(start);
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_millis(2500),
        "released after {waited:?}"
    );

    // Deleting an empty file ends the hold.
    quiet(&events);
    let empty = dir.join("empty.ts");
    std::fs::write(&empty, "").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    std::fs::write(&file, "v3").unwrap();
    std::fs::remove_file(&empty).unwrap();
    let (at, _) = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        at.duration_since(start) < Duration::from_millis(500),
        "{:?}",
        at.duration_since(start)
    );

    let _ = watch.close();
    let _ = std::fs::remove_dir_all(&dir);
}

fn quiet(events: &Receiver<(Instant, String)>) {
    std::thread::sleep(Duration::from_millis(700));
    while events.try_recv().is_ok() {}
}

// When a callback ran, and the file's content at that moment.
fn watch(
    dir: &std::path::Path,
    file: &std::path::Path,
) -> (Receiver<(Instant, String)>, Box<dyn Watch>) {
    let (tx, rx) = channel();
    let file = file.to_path_buf();
    let watch = default()
        .watch_directory(
            dir.to_str().unwrap(),
            std::sync::Arc::new(move |events, _err| {
                if !events.is_empty() {
                    let content = std::fs::read_to_string(&file).unwrap_or_default();
                    let _ = tx.send((Instant::now(), content));
                }
            }),
            Vec::new(),
        )
        .unwrap();
    (rx, watch)
}
