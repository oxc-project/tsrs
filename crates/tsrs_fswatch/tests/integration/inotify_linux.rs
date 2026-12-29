//! Linux lifetime of a privately owned backend. Count the queue and both
//! ends of its wakeup pipe in an isolated child with stable stdio handles.

use crate::testutil_test::{TestT, new_tmp_dir};
use std::sync::{Arc, Barrier};
use tsrs_fswatch::watcher::{PlatformWatcher, Watcher};

fn descriptors() -> (usize, usize) {
    let mut queues = 0;
    let mut pipes = 0;
    for entry in std::fs::read_dir("/proc/self/fd").unwrap() {
        let path = std::fs::read_link(entry.unwrap().path()).unwrap();
        let name = path.as_os_str().as_encoded_bytes();
        queues += usize::from(name == b"anon_inode:inotify");
        pipes += usize::from(name.starts_with(b"pipe:["));
    }
    (queues, pipes)
}

#[test]
fn watch_handles_keep_the_poll_descriptors_alive() {
    if !crate::isolated::in_child("inotify_linux::watch_handles_keep_the_poll_descriptors_alive") {
        return;
    }
    let mut t = TestT::new(1);
    let roots = [new_tmp_dir(&mut t), new_tmp_dir(&mut t)];
    let before = descriptors();
    let running = (before.0 + 1, before.1 + 2);
    for _ in 0..4 {
        let watcher = tsrs_fswatch::inotify_linux::init(PlatformWatcher::new("inotify"));
        let start = Barrier::new(2);
        let [first, last] = std::thread::scope(|scope| {
            roots
                .each_ref()
                .map(|root| {
                    scope.spawn(|| {
                        start.wait();
                        watcher.watch_directory(root, Arc::new(|_, _| {}), Vec::new()).unwrap()
                    })
                })
                .map(|task| task.join().unwrap())
        });
        drop(watcher);
        assert_eq!(descriptors(), running);
        first.close().unwrap();
        drop(first);
        assert_eq!(descriptors(), running);
        last.close().unwrap();
        drop(last);
        assert_eq!(descriptors(), before);
    }
}
