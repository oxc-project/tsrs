// windows_test.go, tests of watcher_test.go that the other platforms' suites do not run, and what is particular to the
// Windows port.
#![cfg(windows)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::testutil_test::*;
use tsrs_fswatch::debounce::Debounce;
use tsrs_fswatch::event::{Event, EventKind};
use tsrs_fswatch::pathcompare::BytePathComparer;
use tsrs_fswatch::watcher::{DirWatch, ERR_OVERFLOW, Error};
use tsrs_fswatch::windows::record_changes;

fn dir_watch(dir: &str) -> Arc<DirWatch> {
    DirWatch::new(
        dir.to_string(),
        dir.to_string(),
        &Debounce::new_without_loop_for_test(),
        BytePathComparer::default(),
        None,
        false,
    )
}

// windows_test.go:12
#[test]
fn zero_byte_completion_reports_overflow() {
    let w = dir_watch("C:/watch");
    record_changes(&w, &[0; 16], 0);
    assert!(w.events.get_error().is_some_and(|err| err.is(ERR_OVERFLOW)));
}

// A FILE_NOTIFY_INFORMATION chain, as ReadDirectoryChangesW writes it.
fn records(changes: &[(u32, &str)]) -> (Vec<u32>, usize) {
    let mut buf = Vec::new();
    let mut bytes = 0;
    for (i, (action, name)) in changes.iter().enumerate() {
        let mut name: Vec<u16> = name.encode_utf16().collect();
        let name_bytes = name.len() * 2;
        bytes = buf.len() * 4 + 12 + name_bytes;
        if name.len() % 2 == 1 {
            name.push(0xffff); // padding, not part of the name
        }
        let next = if i + 1 == changes.len() { 0 } else { 12 + name.len() * 2 };
        buf.extend([next as u32, *action, name_bytes as u32]);
        buf.extend(name.chunks(2).map(|c| u32::from(c[0]) | (u32::from(c[1]) << 16)));
    }
    (buf, bytes)
}

#[test]
fn record_chains_are_read_to_the_end() {
    let w = dir_watch("C:/watch");
    let (buf, bytes) =
        records(&[(1, "odd"), (2, "even"), (1, "sub\\r\u{e9}sum\u{e9}.ts"), (5, "")]);
    record_changes(&w, &buf, bytes);
    let mut got: Vec<String> =
        w.events.get_events().iter().map(|e| format!("{} {}", e.kind, e.path)).collect();
    got.sort();
    assert_eq!(
        got,
        [
            "delete C:/watch/even",
            "update C:/watch",
            "update C:/watch/odd",
            "update C:/watch/sub/r\u{e9}sum\u{e9}.ts"
        ]
    );
}

// A directory is modified whenever an entry in it changes; only the entry's own event counts.
#[test]
fn modified_directories_are_not_reported() {
    let mut t = TestT::new(1);
    let dir = new_tmp_dir(&mut t);
    std::fs::create_dir(format!("{dir}/sub")).unwrap();
    std::fs::write(format!("{dir}/a.ts"), "x").unwrap();
    let w = dir_watch(&dir);
    let (buf, bytes) = records(&[(3, "sub"), (3, "a.ts")]);
    record_changes(&w, &buf, bytes);
    let got: Vec<String> = w.events.get_events().into_iter().map(|e| e.path).collect();
    assert_eq!(got, [format!("{dir}/a.ts")]);
}

#[test]
fn a_drive_root_reports_its_children() {
    let w = dir_watch("D:/");
    let got: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&got);
    w.add_callback(
        "D:/",
        "D:/",
        false,
        Arc::new(move |events: Vec<Event>, _: Option<Error>| {
            sink.lock().unwrap().extend(events.into_iter().map(|e| e.path));
        }),
        None,
        "",
    );
    let (buf, bytes) = records(&[(1, "a.ts"), (1, r"sub\b.ts")]);
    record_changes(&w, &buf, bytes);
    w.trigger_callbacks_for_test();
    assert_eq!(*got.lock().unwrap(), ["D:/a.ts"]);
}

// Windows cancels the pending I/O of a thread that exits; a watch must not depend on the thread that made it.
#[test]
fn a_watch_outlives_the_thread_that_made_it() {
    run_for_each_watcher("a_watch_outlives_the_thread_that_made_it", |t, w| {
        let dir = new_tmp_dir(t);
        let r = new_recorder(t, Some(w));
        let sub = std::thread::scope(|s| {
            s.spawn(|| w.watch_directory(&dir, r.callback(), vec![])).join().unwrap()
        })
        .map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(100));
        let f = sub_path(&dir);
        std::fs::write(&f, "x").unwrap();
        let res = expect_contains(&r, EventKind::UPDATE, &f);
        let _ = sub.close();
        res.map(|_| ())
    });
}

#[test]
fn watch_paths_need_a_drive_and_a_separator() {
    for path in ["/dir", "C:dir", "C:"] {
        let Err(err) = tsrs_fswatch::default().watch_directory(path, noop_callback(), vec![])
        else {
            panic!("{path} was accepted");
        };
        assert!(err.to_string().contains("absolute"), "{path}: {err}");
    }
}

// watcher_test.go:984, 2117
#[test]
fn subscribe_dir_rename() {
    run_for_each_watcher("TestSubscribeRenameDir", |t, w| {
        let dir = new_tmp_dir(t);
        let (before, after) = (format!("{dir}/before"), format!("{dir}/after"));
        std::fs::create_dir(&before).unwrap();
        std::fs::write(format!("{before}/file.txt"), "x").unwrap();
        let (r, _) = subscribe_for(t, &dir, w)?;
        std::fs::rename(&before, &after).map_err(|e| e.to_string())?;
        expect_event_set(
            &r,
            vec![want(EventKind::DELETE, &before), want(EventKind::UPDATE, &after)],
        )?;
        Ok(())
    });
}

// watcher_test.go:1252
#[test]
fn subscribe_symlinked_directory_rebases_target_events() {
    run_for_each_watcher("TestSubscribeSymlinkedDirectoryRebasesTargetEvents", |t, w| {
        let dir = new_tmp_dir(t);
        let (target, link) = (format!("{dir}/target"), format!("{dir}/link"));
        std::fs::create_dir(&target).unwrap();
        make_dir_symlink(&target, &link);
        let (r, _) = subscribe_for(t, &link, w)?;
        std::fs::write(format!("{target}/child"), "x").unwrap();
        expect_contains(&r, EventKind::UPDATE, &format!("{link}/child"))?;
        Ok(())
    });
}

// watcher_test.go:2037
#[test]
fn subscribe_many_files_at_once() {
    run_for_each_watcher("TestSubscribeManyFilesAtOnce", |t, w| {
        let dir = new_tmp_dir(t);
        let (r, _) = subscribe_for(t, &dir, w)?;
        let paths: Vec<String> = std::iter::repeat_with(|| sub_path(&dir)).take(50).collect();
        for path in &paths {
            std::fs::write(path, "x").unwrap();
        }
        let want: Vec<WantEvent> = paths.iter().map(|p| want(EventKind::UPDATE, p)).collect();
        let got = to_want_events(&r.wait_for_all(r.deadline(), &want));
        for w in &want {
            if !got.contains(w) {
                fatalf!("missing {w:?} (got {} events)", got.len());
            }
        }
        Ok(())
    });
}

// watcher_test.go:2095
#[test]
fn subscribe_concurrent_subscribe_unsubscribe() {
    run_for_each_watcher("TestSubscribeConcurrentSubscribeUnsubscribe", |t, w| {
        let dir = new_tmp_dir(t);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..20 {
                        if let Ok(sub) = w.watch_directory(&dir, noop_callback(), vec![]) {
                            let _ = sub.close();
                        }
                    }
                });
            }
        });
        Ok(())
    });
}
