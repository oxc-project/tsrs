// tsrs-only: a stale cached subscription descriptor must never close an unrelated file after descriptor reuse.

use std::io::{ErrorKind, PipeWriter, Write, pipe};
use std::os::fd::IntoRawFd;
use std::sync::Arc;

use tsrs_fswatch::debounce::Debounce;
use tsrs_fswatch::kqueue::{
    DirEntry, EntriesID, KqueueBackend, KqueueSubscription, new_kqueue_backend,
};
use tsrs_fswatch::pathcompare::BytePathComparer;
use tsrs_fswatch::watcher::{DirWatch, WatcherImpl};

fn open_fd() -> (i32, PipeWriter) {
    let (reader, writer) = pipe().unwrap();
    (reader.into_raw_fd(), writer)
}

fn reader_is_open(mut writer: &PipeWriter) -> bool {
    // Only the backend owns the read end. Each probe writes at most one byte.
    match writer.write_all(&[1]) {
        Ok(()) => true,
        Err(err) if err.kind() == ErrorKind::BrokenPipe => false,
        Err(err) => panic!("probe pipe: {err}"),
    }
}

fn insert_watch(
    backend: &KqueueBackend,
    watch: &Arc<DirWatch>,
    map_id: EntriesID,
) -> (i32, PipeWriter) {
    let (fd, writer) = open_fd();
    let path = watch.dir.clone();
    let mut st = backend.mu.lock().unwrap();
    st.entry_maps.insert(
        map_id,
        rustc_hash::FxHashMap::from_iter([(
            path.clone(),
            DirEntry {
                path: path.clone(),
                watch_path: path.clone(),
                is_dir: false,
                state: Some(fd),
            },
        )]),
    );
    st.fd_to_entry.insert(fd, (map_id, path.clone()));
    st.subs_by_path.entry(path.clone()).or_default().push(KqueueSubscription {
        id: backend.next_id(),
        dir_watch: Arc::clone(watch),
        path,
        entries: map_id,
    });
    (fd, writer)
}

#[test]
fn closing_watches_owns_only_current_entry_descriptors() {
    const CHILD: &str = "kqueue-descriptor-child";
    if !std::env::args().any(|arg| arg == CHILD) {
        // Descriptor reuse is controlled in a fresh process, without concurrent watchers or directory reads.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "kqueue_test::closing_watches_owns_only_current_entry_descriptors",
                "--nocapture",
                CHILD,
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed;"));
        return;
    }

    let db = Debounce::new_without_loop_for_test();
    let watch = DirWatch::new(
        "/watched".into(),
        "/watched".into(),
        &db,
        BytePathComparer::default(),
        None,
        false,
    );
    let mut ownership_results = Vec::new();
    for shutdown in [false, true] {
        let backend = new_kqueue_backend();
        let (old_fd, _old_writer) = insert_watch(&backend, &watch, 1);
        backend.mu.lock().unwrap().close_entry_locked(1, &watch.dir);
        let (sentinel, sentinel_writer) = open_fd();
        assert_eq!(sentinel, old_fd, "the unrelated file must reuse the closed descriptor");
        let (replacement, replacement_writer) = open_fd();
        {
            let mut st = backend.mu.lock().unwrap();
            st.set_entry_state(1, &watch.dir, Some(replacement));
            st.fd_to_entry.insert(replacement, (1, watch.dir.clone()));
        }
        if shutdown {
            backend.close_subscriptions();
        } else {
            backend.close_watch(&watch).unwrap();
        }
        let sentinel_open = reader_is_open(&sentinel_writer);
        let replacement_open = reader_is_open(&replacement_writer);
        if sentinel_open {
            tsrs_fswatch::kqueue::close_fd(sentinel);
        }
        if replacement_open {
            tsrs_fswatch::kqueue::close_fd(replacement);
        }
        ownership_results.push((shutdown, sentinel_open, replacement_open));
    }

    let overlapping = DirWatch::new(
        watch.dir.clone(),
        watch.dir.clone(),
        &db,
        BytePathComparer::default(),
        None,
        true,
    );
    let backend = new_kqueue_backend();
    let (first, first_writer) = insert_watch(&backend, &watch, 1);
    let (second, second_writer) = insert_watch(&backend, &overlapping, 2);
    backend.close_watch(&watch).unwrap();
    let first_open = reader_is_open(&first_writer);
    let second_open = reader_is_open(&second_writer);
    backend.close_watch(&overlapping).unwrap();
    let second_leaked = reader_is_open(&second_writer);
    if first_open {
        tsrs_fswatch::kqueue::close_fd(first);
    }
    if second_leaked {
        tsrs_fswatch::kqueue::close_fd(second);
    }
    assert_eq!(
        ownership_results,
        [(false, true, false), (true, true, false)],
        "watch close and backend shutdown must preserve reused descriptors and close replacements; \
         overlap: first_open={first_open}, second_open={second_open}, second_leaked={second_leaked}"
    );
    assert!(!first_open, "closing one overlapping watch leaked its descriptor");
    assert!(second_open, "closing one overlapping watch closed the other's descriptor");
    assert!(!second_leaked);
}
