// kqueue_test.go, and a tsrs-only check that closing a watch or shutting the backend down closes only the
// descriptors its entries own now, never a number an unrelated file reused.

use std::cell::RefCell;
use std::io::Write;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::sync::Arc;

use crate::testutil_test::{
    TestResult, TestT, expect_contains, fatalf, new_tmp_dir, subscribe_for, subscribe_for_opts,
    to_want_events, watcher_event_timeout,
};
use tsrs_fswatch::debounce::Debounce;
use tsrs_fswatch::event::{Event, EventKind};
use tsrs_fswatch::kqueue::{
    DirEntry, EntriesID, KQUEUE_VNODE_FFLAGS, KqueueBackend, KqueueIdentity, KqueueSubscription,
    WatchedFd, new_kqueue_backend,
};
use tsrs_fswatch::pathcompare::BytePathComparer;
use tsrs_fswatch::watcher::{
    DirWatch, DwKey, ERR_WATCH_TERMINATED, Error, PlatformWatcher, Watch, WatchOption, Watcher,
    WatcherImpl,
};

fn open_fd() -> OwnedFd {
    std::fs::File::open("/dev/null").unwrap().into()
}

fn is_open(fd: i32) -> bool {
    // SAFETY: F_GETFD only queries the descriptor; the isolated child owns every descriptor tested here.
    unsafe { libc::fcntl(fd, libc::F_GETFD) >= 0 }
}

fn insert_watch(backend: &KqueueBackend, watch: &Arc<DirWatch>, map_id: EntriesID) -> i32 {
    let owned = open_fd();
    let fd = owned.as_raw_fd();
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
                identity: KqueueIdentity::default(),
            },
        )]),
    );
    st.entries_by_watch.insert(DwKey(Arc::clone(watch)), map_id);
    st.fd_to_entry.insert(fd, WatchedFd { fd: owned, entries: map_id, path: path.clone() });
    st.subs_by_path.entry(path.clone()).or_default().push(KqueueSubscription {
        dir_watch: Arc::clone(watch),
        path,
        entries: map_id,
    });
    fd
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
        let old_fd = insert_watch(&backend, &watch, 1);
        backend.mu.lock().unwrap().close_entry_locked(1, &watch.dir);
        // Not owned here, so that a wrong close fails the assertion below and not this test's own close.
        let sentinel = open_fd().into_raw_fd();
        assert_eq!(sentinel, old_fd, "the unrelated file must reuse the closed descriptor");
        let replacement_fd = open_fd();
        let replacement = replacement_fd.as_raw_fd();
        {
            let mut st = backend.mu.lock().unwrap();
            st.set_entry_state(1, &watch.dir, Some(replacement));
            st.fd_to_entry.insert(
                replacement,
                WatchedFd { fd: replacement_fd, entries: 1, path: watch.dir.clone() },
            );
        }
        if shutdown {
            backend.close_subscriptions();
        } else {
            backend.close_watch(&watch).unwrap();
        }
        let sentinel_open = is_open(sentinel);
        let replacement_open = is_open(replacement);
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
    let first = insert_watch(&backend, &watch, 1);
    let second = insert_watch(&backend, &overlapping, 2);
    backend.close_watch(&watch).unwrap();
    let first_open = is_open(first);
    let second_open = is_open(second);
    backend.close_watch(&overlapping).unwrap();
    let second_leaked = is_open(second);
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

// Go's tests run these with the real `*testing.T`, without the retry wrapper.
fn run_once(name: &str, body: impl FnOnce(&mut TestT) -> TestResult) {
    let mut t = TestT::new(1);
    if let Err(msg) = body(&mut t) {
        panic!("{name}: {msg}");
    }
}

fn write(path: &str, data: &str) -> TestResult {
    std::fs::write(path, data).map_err(|e| e.to_string())
}

fn mkdir(path: &str) -> TestResult {
    std::fs::create_dir(path).map_err(|e| e.to_string())
}

fn rename(from: &str, to: &str) -> TestResult {
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

fn close(sub: &Arc<dyn Watch>) -> TestResult {
    sub.close().map_err(|e| e.to_string())
}

thread_local! {
    // The backend the next test watcher's factory returns (Go's factory closure captures it).
    static TEST_BACKEND: RefCell<Option<Arc<KqueueBackend>>> = const { RefCell::new(None) };
}

// kqueue_test.go:15
fn new_test_kqueue_watcher() -> (PlatformWatcher, Arc<KqueueBackend>) {
    let impl_ = Arc::new(new_kqueue_backend());
    TEST_BACKEND.set(Some(Arc::clone(&impl_)));
    let mut w = PlatformWatcher::new("kqueue");
    w.factory = Some(|| {
        TEST_BACKEND.take().expect("each test watcher creates its backend once")
            as Arc<dyn WatcherImpl>
    });
    (w, impl_)
}

#[test]
fn handles_keep_the_local_watcher_alive_until_the_last_drop() {
    let mut t = TestT::new(1);
    let root = new_tmp_dir(&mut t);
    let (watcher, backend) = new_test_kqueue_watcher();
    let first = watcher.watch_directory(&root, Arc::new(|_, _| {}), vec![]).unwrap();
    let second = watcher.watch_directory(&root, Arc::new(|_, _| {}), vec![]).unwrap();
    drop(watcher);
    first.close().unwrap();
    drop(first);
    assert!(backend.kq.load(Ordering::SeqCst) >= 0);
    second.close().unwrap();
    second.close().unwrap();
    drop(second);
    assert_eq!(backend.kq.load(Ordering::SeqCst), -1);
}

// kqueue_test.go:22
fn open_kqueue_test_file(path: &str) -> Result<std::fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())
}

// (device, inode) of an open descriptor (Go `unix.Fstat`).
fn fstat_identity(fd: i32) -> Result<(u64, u64), std::io::Error> {
    // SAFETY: zeroed `stat` is a valid out-parameter.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `st` is a live, writable `stat` out-parameter; fstat only queries the descriptor.
    if unsafe { libc::fstat(fd, &raw mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((st.st_dev as u64, st.st_ino as u64))
}

// kqueue_test.go:33
// Find the descriptor opened by a subscription using its inode, not backend
// bookkeeping. The caller keeps a file open below the subscription's fds.
fn kqueue_test_descriptor(path: &str, lower: i32) -> Result<i32, String> {
    use std::os::unix::fs::MetadataExt;
    let upper = std::fs::File::open("/dev/null").map_err(|e| e.to_string())?;
    let want = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let want = (want.dev(), want.ino());
    let mut found = -1;
    for fd in lower + 1..upper.as_raw_fd() {
        if fstat_identity(fd).is_ok_and(|st| st == want) {
            if found != -1 {
                fatalf!("multiple descriptors for {path}");
            }
            found = fd;
        }
    }
    if found == -1 {
        fatalf!("no descriptor for {path}");
    }
    Ok(found)
}

// kqueue_test.go:60 (an error Go reports with Errorf and continues)
fn require_kqueue_descriptor_closed(fd: i32) -> Option<String> {
    match fstat_identity(fd) {
        Err(err) if err.raw_os_error() == Some(libc::EBADF) => None,
        result => Some(format!("descriptor {fd} was not released: {result:?}")),
    }
}

fn errors_result(errors: &[String]) -> TestResult {
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

// kqueue_test.go:68
#[test]
fn kqueue_replaced_file_descriptor_lifetime() {
    // Controls descriptor reuse within this process.
    if !crate::isolated::in_child("kqueue_test::kqueue_replaced_file_descriptor_lifetime") {
        return;
    }
    for shutdown in [false, true] {
        let name = if shutdown { "shutdown" } else { "close-watch" };
        run_once(name, |t| replaced_file_descriptor_lifetime(t, shutdown));
    }
}

fn replaced_file_descriptor_lifetime(t: &mut TestT, shutdown: bool) -> TestResult {
    let (w, impl_) = new_test_kqueue_watcher();
    let root = new_tmp_dir(t);
    // Start the backend before reserving a lower descriptor slot.
    let anchor_dir = new_tmp_dir(t);
    let (_, anchor) = subscribe_for(t, &anchor_dir, &w)?;
    let dir = format!("{root}/watched");
    mkdir(&dir)?;
    let path = format!("{dir}/file");
    let replacement = format!("{root}/replacement");
    for p in [&path, &replacement] {
        write(p, "before")?;
    }
    let spare = open_kqueue_test_file(&format!("{root}/spare"))?;
    let spare_fd = spare.as_raw_fd();
    let (rec, sub) = subscribe_for(t, &dir, &w)?;
    let old_fd = kqueue_test_descriptor(&path, spare_fd)?;

    // Atomic replacement must rewatch the new inode. Freeing a lower
    // slot ensures the rewatch cannot retain the old fd number.
    drop(spare);
    rename(&replacement, &path)?;
    expect_contains(&rec, EventKind::UPDATE, &path)?;
    let current_fd = kqueue_test_descriptor(&path, spare_fd - 1)?;
    if current_fd == old_fd {
        fatalf!("replacement did not reuse the lower descriptor slot");
    }
    write(&path, "after")?;
    expect_contains(&rec, EventKind::UPDATE, &path)?;

    // Put an unrelated live file in the old descriptor slot.
    let reused = loop {
        let file = open_kqueue_test_file(&format!("{root}/unrelated"))?;
        if file.as_raw_fd() > old_fd {
            fatalf!("old descriptor is still in use");
        }
        if file.as_raw_fd() == old_fd {
            break file;
        }
        // Go closes each file it opened when the test ends.
        t.cleanup(move || drop(file));
    };
    if shutdown {
        impl_.shutdown();
    } else {
        close(&sub)?;
    }
    let mut errors = Vec::new();
    if let Err(err) = (&reused).write_all(b"still open") {
        errors.push(format!("closing the watch closed an unrelated file: {err}"));
        // Another owner already closed it; dropping the `File` would close the number again.
        let _ = reused.into_raw_fd();
    }
    errors.extend(require_kqueue_descriptor_closed(current_fd));
    close(&sub)?;
    close(&anchor)?;
    errors_result(&errors)
}

// kqueue_test.go:144
#[test]
fn kqueue_root_replacement_descriptor_lifetime() {
    // Controls descriptor reuse within this process.
    if !crate::isolated::in_child("kqueue_test::kqueue_root_replacement_descriptor_lifetime") {
        return;
    }
    for rename in [false, true] {
        let name = if rename { "rename" } else { "delete" };
        run_once(name, |t| root_replacement_descriptor_lifetime(t, rename));
    }
}

fn root_replacement_descriptor_lifetime(t: &mut TestT, rename_root: bool) -> TestResult {
    let (w, _) = new_test_kqueue_watcher();
    let root = new_tmp_dir(t);
    let dir = format!("{root}/watched");
    mkdir(&dir)?;
    let (parent_rec, parent) = subscribe_for(t, &root, &w)?;
    let unrelated = new_tmp_dir(t);
    let lower = open_kqueue_test_file(&format!("{unrelated}/lower"))?;
    let (terminated_tx, terminated) = std::sync::mpsc::sync_channel::<Error>(1);
    let sub: Arc<dyn Watch> = Arc::from(
        w.watch_directory(
            &dir,
            Arc::new(move |_events: Vec<Event>, err: Option<Error>| {
                if let Some(err) = err {
                    let _ = terminated_tx.try_send(err);
                }
            }),
            Vec::new(),
        )
        .map_err(|e| e.to_string())?,
    );
    let cleanup_sub = Arc::clone(&sub);
    t.cleanup(move || {
        let _ = cleanup_sub.close();
    });
    let old_fd = kqueue_test_descriptor(&dir, lower.as_raw_fd())?;
    if rename_root {
        rename(&dir, &format!("{unrelated}/moved"))?;
    } else {
        std::fs::remove_dir(&dir).map_err(|e| e.to_string())?;
    }
    match terminated.recv_timeout(watcher_event_timeout(t, &w)) {
        Ok(err) => {
            if !err.is(ERR_WATCH_TERMINATED) {
                fatalf!("unexpected root error: {err}");
            }
        }
        Err(_) => fatalf!("root watch did not terminate"),
    }
    expect_contains(&parent_rec, EventKind::DELETE, &dir)?;
    let mut errors = Vec::new();
    errors.extend(require_kqueue_descriptor_closed(old_fd));
    close(&sub)?;
    mkdir(&dir)?;
    expect_contains(&parent_rec, EventKind::UPDATE, &dir)?;
    let parent_fd = kqueue_test_descriptor(&dir, -1)?;

    let lower_new = open_kqueue_test_file(&format!("{unrelated}/lower-new"))?;
    let (rec, replacement) = subscribe_for(t, &dir, &w)?;
    let current_fd = kqueue_test_descriptor(&dir, lower_new.as_raw_fd())?;
    close(&parent)?;
    errors.extend(require_kqueue_descriptor_closed(parent_fd));
    let file = format!("{dir}/new-file");
    write(&file, "after")?;
    expect_contains(&rec, EventKind::UPDATE, &file)?;
    close(&replacement)?;
    errors.extend(require_kqueue_descriptor_closed(current_fd));
    errors_result(&errors)
}

// kqueue_test.go:225
#[test]
fn kqueue_symlink_watch_survives_parent_change() {
    run_once("kqueue_symlink_watch_survives_parent_change", |t| {
        let (w, _) = new_test_kqueue_watcher();
        let root = new_tmp_dir(t);
        let target = new_tmp_dir(t);
        let link = format!("{root}/link");
        std::os::unix::fs::symlink(&target, &link).map_err(|e| e.to_string())?;
        let (parent_rec, parent) = subscribe_for(t, &root, &w)?;
        let (link_rec, _) = subscribe_for(t, &link, &w)?;

        let sibling = format!("{root}/sibling");
        write(&sibling, "")?;
        expect_contains(&parent_rec, EventKind::UPDATE, &sibling)?;
        let file = format!("{target}/file");
        write(&file, "before parent close")?;
        expect_contains(&link_rec, EventKind::UPDATE, &format!("{link}/file"))?;
        close(&parent)?;
        write(&file, "after parent close")?;
        expect_contains(&link_rec, EventKind::UPDATE, &format!("{link}/file"))?;
        let errs = link_rec.take_errs();
        if !errs.is_empty() {
            fatalf!("unchanged symlink watch received errors: {errs:?}");
        }
        Ok(())
    });
}

// kqueue_test.go:259
#[test]
fn kqueue_unopened_recursive_entry_removal() {
    run_once("kqueue_unopened_recursive_entry_removal", |t| {
        let (w, _) = new_test_kqueue_watcher();
        let root = new_tmp_dir(t);
        let (rec, _) = subscribe_for(t, &root, &w)?;
        let staging = format!("{}/staging", new_tmp_dir(t));
        mkdir(&staging)?;
        std::os::unix::fs::symlink(format!("{staging}/missing"), format!("{staging}/dangling"))
            .map_err(|e| e.to_string())?;
        let destination = format!("{root}/subtree");
        rename(&staging, &destination)?;
        let link = format!("{destination}/dangling");
        expect_contains(&rec, EventKind::UPDATE, &link)?;
        std::fs::remove_file(&link).map_err(|e| e.to_string())?;
        expect_contains(&rec, EventKind::DELETE, &link)?;
        write(&link, "replacement")?;
        expect_contains(&rec, EventKind::UPDATE, &link)?;
        Ok(())
    });
}

// Go `unix.SetKevent`.
fn set_kevent(fd: i32, filter: i16, flags: u16) -> libc::kevent {
    // SAFETY: `kevent` is a plain C struct; all-zero is a valid value.
    let mut ev: libc::kevent = unsafe { std::mem::zeroed() };
    ev.ident = fd as _;
    ev.filter = filter as _;
    ev.flags = flags as _;
    ev
}

// Go `unix.Kevent(kq, changes, nil, nil)`.
fn kevent(kq: i32, changes: &[libc::kevent]) -> TestResult {
    // SAFETY: `changes` holds initialized kevent structs; no event list is requested.
    let r = unsafe {
        libc::kevent(
            kq,
            changes.as_ptr(),
            changes.len() as libc::c_int,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if r < 0 {
        fatalf!("{}", std::io::Error::last_os_error());
    }
    Ok(())
}

// kqueue_test.go:286
#[test]
fn kqueue_replacement_watch_before_parent_dispatch() {
    // Locates descriptors to control kernel event delivery.
    if !crate::isolated::in_child("kqueue_test::kqueue_replacement_watch_before_parent_dispatch") {
        return;
    }
    run_once("kqueue_replacement_watch_before_parent_dispatch", |t| {
        let (w, impl_) = new_test_kqueue_watcher();
        let anchor_dir = new_tmp_dir(t);
        let _ = subscribe_for(t, &anchor_dir, &w)?;
        let root = new_tmp_dir(t);
        let child = format!("{root}/child");
        mkdir(&child)?;
        let lower_dir = new_tmp_dir(t);
        let lower = open_kqueue_test_file(&format!("{lower_dir}/lower"))?;
        let (parent_rec, _) = subscribe_for(t, &root, &w)?;
        let root_fd = kqueue_test_descriptor(&root, lower.as_raw_fd())?;
        let child_fd = kqueue_test_descriptor(&child, lower.as_raw_fd())?;

        // Pause kernel event delivery while the public API subscribes to the
        // replacement. On macOS, EV_DISABLE and EV_ENABLE also set the watch's
        // event mask, so both pass the backend's full mask.
        let kq = impl_.kq.lock().unwrap().as_ref().unwrap().as_raw_fd();
        let mut changes = [root_fd, child_fd].map(|fd| {
            let mut change = set_kevent(fd, libc::EVFILT_VNODE, libc::EV_DISABLE);
            change.fflags = KQUEUE_VNODE_FFLAGS;
            change
        });
        kevent(kq, &changes)?;
        let old_child_dir = new_tmp_dir(t);
        rename(&child, &format!("{old_child_dir}/old-child"))?;
        mkdir(&child)?;
        let (child_rec, _) = subscribe_for(t, &child, &w)?;
        changes[0] = set_kevent(root_fd, libc::EVFILT_VNODE, libc::EV_ENABLE);
        changes[0].fflags = KQUEUE_VNODE_FFLAGS;
        kevent(kq, &changes[..1])?;
        let barrier = format!("{root}/barrier");
        write(&barrier, "")?;
        expect_contains(&parent_rec, EventKind::UPDATE, &barrier)?;

        let file = format!("{child}/file");
        write(&file, "replacement")?;
        expect_contains(&child_rec, EventKind::UPDATE, &file)?;
        let errs = child_rec.take_errs();
        if !errs.is_empty() {
            fatalf!("replacement watch received errors: {errs:?}");
        }
        Ok(())
    });
}

// kqueue_test.go:337
#[test]
fn kqueue_ancestor_rename_terminates_nested_watch() {
    for recursive in [false, true] {
        let name = if recursive { "recursive" } else { "non-recursive" };
        run_once(name, |t| ancestor_rename_terminates_nested_watch(t, recursive));
    }
}

fn ancestor_rename_terminates_nested_watch(t: &mut TestT, recursive: bool) -> TestResult {
    let (w, _) = new_test_kqueue_watcher();
    let root = new_tmp_dir(t);
    let ancestor = format!("{root}/moved");
    let nested = format!("{ancestor}/nested");
    let sibling = format!("{root}/moved-other");
    for dir in [&nested, &sibling] {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        write(&format!("{dir}/file"), "before")?;
    }
    let opts = if recursive { vec![WatchOption::Recursive] } else { Vec::new() };
    let (parent_rec, parent) = subscribe_for_opts(t, &root, &w, opts)?;
    let (nested_rec, nested_sub) = subscribe_for(t, &nested, &w)?;
    let (sibling_rec, sibling_sub) = subscribe_for(t, &sibling, &w)?;
    let destination = format!("{}/renamed", new_tmp_dir(t));
    rename(&ancestor, &destination)?;
    expect_contains(&parent_rec, EventKind::DELETE, &ancestor)?;
    expect_contains(&nested_rec, EventKind::DELETE, &nested)?;
    let terminated = nested_rec.take_errs().iter().any(|err| err.is(ERR_WATCH_TERMINATED));
    if !terminated {
        fatalf!("nested watch did not receive ErrWatchTerminated");
    }

    write(&format!("{destination}/nested/file"), "after")?;
    let events = nested_rec.next(watcher_event_timeout(t, &w));
    if !events.is_empty() {
        fatalf!("terminated watch delivered stale events: {:?}", to_want_events(&events));
    }
    close(&nested_sub)?;
    close(&nested_sub)?;

    let file = format!("{root}/parent-file");
    write(&file, "parent")?;
    expect_contains(&parent_rec, EventKind::UPDATE, &file)?;
    close(&parent)?;
    let sibling_file = format!("{sibling}/file");
    write(&sibling_file, "sibling")?;
    expect_contains(&sibling_rec, EventKind::UPDATE, &sibling_file)?;
    close(&sibling_sub)?;
    Ok(())
}
