// inotify_linux.go: inotify backend (Linux).
//
// One inotify instance, a poll loop on its own thread (Go: goroutine) that also watches a wake-up pipe for
// shutdown. Each watched directory (every subdirectory in recursive mode) gets one watch descriptor; events are
// routed to the subscriptions registered for that descriptor. Go protects `subscriptions` with watcherBase.mu;
// here it has its own mutex, always taken after watcherBase.mu where Go holds that lock.

#![forbid(unsafe_code)]

use rustc_hash::FxHashMap;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, Reader, WatchFlags};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, pipe_with};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::{Arc, Mutex};

use crate::walkdir_unix::walk_dir;
use crate::watch_loop::WatchLoop;
use crate::watcher::{
    DirWatch, DwKey, ERR_OVERFLOW, Error, PlatformWatcher, WatcherBase, WatcherImpl,
    err_watched_directory_removed,
};

const INOTIFY_BUFFER_SIZE: usize = 8192;

#[derive(Clone)]
struct InotifySubscription {
    path: String,
    watch_path: String,
    dir_watch: Arc<DirWatch>,
}

pub struct InotifyBackend {
    base: WatcherBase,

    poll: WatchLoop<OwnedFd>,
    subscriptions: Mutex<FxHashMap<i32, Vec<InotifySubscription>>>, // multimap<wd, sub>
}

// inotify_linux.go:117 (init)
pub fn init(mut w: PlatformWatcher) -> PlatformWatcher {
    w.factory = Some(|| Arc::new(new_inotify_backend()) as Arc<dyn WatcherImpl>);
    w
}

// inotify_linux.go:121
fn new_inotify_backend() -> InotifyBackend {
    InotifyBackend {
        base: WatcherBase::default(),
        poll: WatchLoop::default(),
        subscriptions: Mutex::new(FxHashMap::default()),
    }
}

impl InotifyBackend {
    // inotify_linux.go:136
    fn run_loop(&self, fd: BorrowedFd<'_>, wake: BorrowedFd<'_>) -> Result<(), Error> {
        let mut pollfds = [PollFd::new(&wake, PollFlags::IN), PollFd::new(&fd, PollFlags::IN)];
        let timeout = Timespec { tv_sec: 0, tv_nsec: 500_000_000 };
        let mut buf = [MaybeUninit::uninit(); INOTIFY_BUFFER_SIZE];
        let mut reader = Reader::new(fd, &mut buf);
        let mut touched = Vec::new();
        self.base.notify_started();
        loop {
            match poll(&mut pollfds, Some(&timeout)) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(err) => return Err(Error::new(format!("unable to poll: {err}"))),
            }
            if !pollfds[0].revents().is_empty() {
                return Ok(());
            }
            if !pollfds[1].revents().is_empty() {
                self.handle_events(&mut reader, &mut touched)?;
            }
        }
    }

    fn remove_watch(&self, wd: i32) -> Result<(), Error> {
        self.poll.with_queue(|fd| {
            inotify::remove_watch(fd, wd).map_err(|err| Error::from_errno(err.raw_os_error()))
        })
    }

    // inotify_linux.go:246
    fn watch_dir(
        &self,
        subs: &mut FxHashMap<i32, Vec<InotifySubscription>>,
        w: &Arc<DirWatch>,
        path: &str,
        watch_path: &str,
    ) -> Result<i32, Error> {
        let wd = self.poll.with_queue(|fd| {
            inotify::add_watch(fd, watch_path, watch_mask())
                .map_err(|err| Error::from_errno(err.raw_os_error()))
        })?;
        let sub = InotifySubscription {
            path: path.to_string(),
            watch_path: watch_path.to_string(),
            dir_watch: Arc::clone(w),
        };
        subs.entry(wd).or_default().push(sub);
        Ok(wd)
    }

    // inotify_linux.go:257
    fn handle_events(
        &self,
        reader: &mut Reader<'_, BorrowedFd<'_>>,
        touched: &mut Vec<Arc<DirWatch>>,
    ) -> Result<(), Error> {
        loop {
            let ev = match reader.next() {
                Ok(event) => event,
                Err(Errno::AGAIN) => break,
                Err(err) => return Err(Error::new(format!("Error reading from inotify: {err}"))),
            };
            if ev.events().contains(ReadFlags::QUEUE_OVERFLOW) {
                let _base = self.base.mu.lock().unwrap();
                let subs = self.subscriptions.lock().unwrap();
                #[expect(
                    clippy::iter_over_hash_type,
                    reason = "sets the same ErrOverflow on every watch; `touched` only drives coalesced notifies; Go ranges the map too"
                )]
                for list in subs.values() {
                    for sub in list {
                        sub.dir_watch.events.set_error(ERR_OVERFLOW.into());
                        touch(touched, &sub.dir_watch);
                    }
                }
                continue;
            }
            let name = tsrs_core::utf8::from_utf8_lossy(
                ev.file_name().map_or(&[], std::ffi::CStr::to_bytes),
            );
            self.handle_event(ev.wd(), ev.events(), &name, touched);
        }
        for w in touched.drain(..) {
            w.notify();
        }
        Ok(())
    }

    // inotify_linux.go:316
    fn handle_event(
        &self,
        wd: i32,
        events: ReadFlags,
        name: &str,
        touched: &mut Vec<Arc<DirWatch>>,
    ) {
        let _base = self.base.mu.lock().unwrap();
        let mut subs = self.subscriptions.lock().unwrap();
        let list = subs.get(&wd).cloned().unwrap_or_default();
        for s in &list {
            if self.handle_subscription(&mut subs, events, name, s) {
                touch(touched, &s.dir_watch);
            }
        }
    }

    // inotify_linux.go:332
    fn handle_subscription(
        &self,
        subs: &mut FxHashMap<i32, Vec<InotifySubscription>>,
        events: ReadFlags,
        name: &str,
        sub: &InotifySubscription,
    ) -> bool {
        let w = &sub.dir_watch;
        let mut path = sub.path.clone();
        let mut watch_path = sub.watch_path.clone();
        let is_dir = events.contains(ReadFlags::ISDIR);
        if !name.is_empty() {
            path = format!("{path}/{name}");
            watch_path = format!("{watch_path}/{name}");
        }

        // tsrs-only (`set_write_settling`): a close has no event of its own; it releases the callbacks.
        if events.contains(ReadFlags::CLOSE_WRITE) {
            w.write_finished(&path);
            return false;
        }
        if events.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO) {
            w.events.create(&path);
            if events.contains(ReadFlags::CREATE)
                && !is_dir
                && crate::watcher::write_settling()
                && is_regular_file(&watch_path)
            {
                w.write_started(&path);
            }
            if is_dir && w.recursive {
                let mut dirs = Vec::new();
                let _ = walk_dir(&watch_path, true, &mut |p, p_is_dir| {
                    if p_is_dir {
                        dirs.push(p.to_string());
                    }
                    Ok(())
                });
                for p in dirs {
                    let _ = self.watch_dir(subs, w, &w.display_path(&p), &p);
                }
            }
        } else if events.contains(ReadFlags::MODIFY) {
            w.events.update(&path);
            if crate::watcher::write_settling() {
                w.write_started(&path);
            }
        } else if events.intersects(
            ReadFlags::DELETE
                | ReadFlags::DELETE_SELF
                | ReadFlags::MOVED_FROM
                | ReadFlags::MOVE_SELF,
        ) {
            let is_self_event = events.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF);
            if is_self_event && path != w.dir {
                return false;
            }
            if is_self_event || is_dir {
                let wds: Vec<i32> = subs.keys().copied().collect();
                for wd in wds {
                    let list = subs.get_mut(&wd).unwrap();
                    list.retain(|s| {
                        !(s.path == path
                            || (s.path.len() > path.len()
                                && s.path.as_bytes()[path.len()] == b'/'
                                && s.path.starts_with(&path)))
                    });
                    if list.is_empty() {
                        let _ = self.remove_watch(wd);
                        subs.remove(&wd);
                    }
                }
            }
            w.events.remove(&path);
            // tsrs-only: a file moved or deleted while its writer has it open is closed under its new name or without
            // an event, so nothing else would release the callbacks.
            if !is_dir {
                w.write_finished(&path);
            }
            if is_self_event && path == w.dir {
                w.events.set_error(err_watched_directory_removed());
            }
        }
        true
    }
}

// tsrs-only: with write settling (`set_write_settling`), also the closes of files opened for writing.
fn watch_mask() -> WatchFlags {
    let mut flags = WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::DELETE_SELF
        | WatchFlags::MODIFY
        | WatchFlags::MOVE_SELF
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::DONT_FOLLOW
        | WatchFlags::ONLYDIR
        | WatchFlags::EXCL_UNLINK;
    if crate::watcher::write_settling() {
        flags |= WatchFlags::CLOSE_WRITE;
    }
    flags
}

// A created entry that a writer may still be writing: a regular file (not a directory, symlink or device, which get
// no close event).
#[expect(
    clippy::filetype_is_file,
    reason = "only a regular file is written and closed; the other types are what it excludes"
)]
fn is_regular_file(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn touch(touched: &mut Vec<Arc<DirWatch>>, w: &Arc<DirWatch>) {
    if !touched.iter().any(|t| Arc::ptr_eq(t, w)) {
        touched.push(Arc::clone(w));
    }
}

impl WatcherImpl for InotifyBackend {
    fn base(&self) -> &WatcherBase {
        &self.base
    }

    // inotify_linux.go:136
    fn start(self: Arc<Self>) -> Result<(), Error> {
        let pipe = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)
            .map_err(|err| Error::new(format!("unable to open pipe: {err}")))?;
        let queue = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
            .map_err(|err| Error::new(format!("unable to initialize inotify: {err}")))?;
        self.poll.run(queue, pipe, |fd, wake| self.run_loop(fd.as_fd(), wake))
    }

    // inotify_linux.go:204
    fn shutdown(&self) {
        self.poll.shutdown();
    }

    // inotify_linux.go:215
    fn subscribe(&self, w: &Arc<DirWatch>) -> Result<(), Error> {
        let mut subs = self.subscriptions.lock().unwrap();
        if !w.recursive {
            if let Err(err) = self.watch_dir(&mut subs, w, &w.dir, &w.physical_dir) {
                return Err(Error::wrap(
                    format!("inotify_add_watch on '{}' failed: {err}", w.dir),
                    &err,
                ));
            }
            return Ok(());
        }
        let result = walk_dir(&w.physical_dir, true, &mut |watch_path, is_dir| {
            if !is_dir {
                return Ok(());
            }
            let path = w.display_path(watch_path);
            if let Err(err) = self.watch_dir(&mut subs, w, &path, watch_path) {
                return Err(Error::wrap(
                    format!("inotify_add_watch on '{path}' failed: {err}"),
                    &err,
                ));
            }
            Ok(())
        });
        if let Err(err) = result {
            drop(subs);
            let _ = self.close_watch(w);
            return Err(err);
        }
        Ok(())
    }

    // inotify_linux.go:401
    fn close_watch(&self, w: &Arc<DirWatch>) -> Result<(), Error> {
        let mut subs = self.subscriptions.lock().unwrap();
        let key = DwKey(Arc::clone(w));
        let mut first_err = None;
        let wds: Vec<i32> = subs.keys().copied().collect();
        for wd in wds {
            let list = subs.get_mut(&wd).unwrap();
            let before = list.len();
            list.retain(|s| DwKey(Arc::clone(&s.dir_watch)) != key);
            if list.len() == before {
                continue;
            }
            if list.is_empty() {
                if let Err(err) = self.remove_watch(wd)
                    && first_err.is_none()
                {
                    first_err =
                        Some(Error::wrap(format!("unable to remove dirWatch: {err}"), &err));
                }
                subs.remove(&wd);
            }
        }
        first_err.map_or(Ok(()), Err)
    }
}
