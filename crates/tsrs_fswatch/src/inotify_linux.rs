// inotify_linux.go: inotify backend (Linux).
//
// One inotify instance, a poll loop on its own thread (Go: goroutine) that also watches a wake-up pipe for
// shutdown. Each watched directory (every subdirectory in recursive mode) gets one watch descriptor; events are
// routed to the subscriptions registered for that descriptor. Go protects `subscriptions` with watcherBase.mu;
// here it has its own mutex, always taken after watcherBase.mu where Go holds that lock (subscribe and closeWatch
// run under it via watch_add_many / watch_remove; handleEvent and closeFDs take it first).

use rustc_hash::FxHashMap;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify;
use rustix::io::Errno;
use std::io::{PipeReader, PipeWriter, Write};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Condvar, Mutex};

use crate::walkdir_unix::walk_dir;
use crate::watcher::{
    DirWatch, DwKey, ERR_OVERFLOW, Error, PlatformWatcher, WatcherBase, WatcherImpl,
    err_watched_directory_removed,
};

const INOTIFY_MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_DELETE_SELF
    | libc::IN_MODIFY
    | libc::IN_MOVE_SELF
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_DONT_FOLLOW
    | libc::IN_ONLYDIR
    | libc::IN_EXCL_UNLINK;
const INOTIFY_BUFFER_SIZE: usize = 8192;

#[derive(Clone)]
struct InotifySubscription {
    path: String,
    watch_path: String,
    dir_watch: Arc<DirWatch>,
}

pub struct InotifyBackend {
    base: WatcherBase,

    // None before the loop starts and after it has ended.
    pipe_writer: Mutex<Option<PipeWriter>>,
    inotify: Mutex<Option<Arc<OwnedFd>>>,
    subscriptions: Mutex<FxHashMap<i32, Vec<InotifySubscription>>>, // multimap<wd, sub>
    ended: Mutex<bool>,
    ended_cv: Condvar,
}

// inotify_linux.go:66 (init)
pub fn init(mut w: PlatformWatcher) -> PlatformWatcher {
    w.factory = Some(|| Arc::new(new_inotify_backend()) as Arc<dyn WatcherImpl>);
    w
}

// inotify_linux.go:70
fn new_inotify_backend() -> InotifyBackend {
    InotifyBackend {
        base: WatcherBase::default(),
        pipe_writer: Mutex::new(None),
        inotify: Mutex::new(None),
        subscriptions: Mutex::new(FxHashMap::default()),
        ended: Mutex::new(false),
        ended_cv: Condvar::new(),
    }
}

fn from_errno(err: Errno) -> Error {
    Error::from_errno(err.raw_os_error())
}

impl InotifyBackend {
    fn run_loop(&self, pipe_reader: &PipeReader) -> Result<(), Error> {
        let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)
            .map_err(|err| {
                Error::new(format!("unable to initialize inotify: {}", std::io::Error::from(err)))
            })?;
        let fd = Arc::new(fd);
        *self.inotify.lock().unwrap() = Some(Arc::clone(&fd));

        let mut pollfds =
            [PollFd::new(pipe_reader, PollFlags::IN), PollFd::new(&*fd, PollFlags::IN)];
        let timeout = Timespec { tv_sec: 0, tv_nsec: 500_000_000 };

        self.base.notify_started();

        let mut buf = vec![MaybeUninit::uninit(); INOTIFY_BUFFER_SIZE];
        let mut reader = inotify::Reader::new(&*fd, &mut buf);
        loop {
            match poll(&mut pollfds, Some(&timeout)) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(err) => {
                    return Err(Error::new(format!(
                        "unable to poll: {}",
                        std::io::Error::from(err)
                    )));
                }
            }
            if !pollfds[0].revents().is_empty() {
                break;
            }
            if !pollfds[1].revents().is_empty() {
                self.handle_events(&mut reader)?;
            }
        }
        Ok(())
    }

    // inotify_linux.go:136
    fn close_fds(&self) {
        let _base = self.base.mu.lock().unwrap();
        *self.pipe_writer.lock().unwrap() = None;
        *self.inotify.lock().unwrap() = None;
    }

    // The inotify instance; EBADF once the loop has ended, as from a call on Go's closed descriptor.
    fn inotify(&self) -> Result<Arc<OwnedFd>, Errno> {
        self.inotify.lock().unwrap().clone().ok_or(Errno::BADF)
    }

    // inotify_linux.go:205
    fn watch_dir(
        &self,
        subs: &mut FxHashMap<i32, Vec<InotifySubscription>>,
        w: &Arc<DirWatch>,
        path: &str,
        watch_path: &str,
    ) -> Result<i32, Error> {
        let flags = inotify::WatchFlags::from_bits_retain(watch_mask());
        let wd = self
            .inotify()
            .and_then(|fd| inotify::add_watch(&*fd, watch_path, flags))
            .map_err(from_errno)?;
        let sub = InotifySubscription {
            path: path.to_string(),
            watch_path: watch_path.to_string(),
            dir_watch: Arc::clone(w),
        };
        subs.entry(wd).or_default().push(sub);
        Ok(wd)
    }

    // inotify_linux.go:218
    fn handle_events(&self, reader: &mut inotify::Reader<'_, &OwnedFd>) -> Result<(), Error> {
        let mut watchers_touched: Vec<Arc<DirWatch>> = Vec::new();

        loop {
            let ev = match reader.next() {
                Ok(ev) => ev,
                Err(Errno::AGAIN) => break,
                Err(err) => {
                    return Err(Error::new(format!(
                        "Error reading from inotify: {}",
                        std::io::Error::from(err)
                    )));
                }
            };
            let mask = ev.events().bits();
            if mask & libc::IN_Q_OVERFLOW != 0 {
                let _base = self.base.mu.lock().unwrap();
                let subs = self.subscriptions.lock().unwrap();
                #[expect(
                    clippy::iter_over_hash_type,
                    reason = "sets the same ErrOverflow on every watch; `touched` only drives coalesced notifies; Go ranges the map too"
                )]
                for list in subs.values() {
                    for sub in list {
                        sub.dir_watch.events.set_error(ERR_OVERFLOW.into());
                        touch(&mut watchers_touched, &sub.dir_watch);
                    }
                }
                continue;
            }

            let name = ev
                .file_name()
                .map_or_default(|name| tsrs_core::utf8::from_utf8_lossy(name.to_bytes()));
            self.handle_event(ev.wd(), mask, &name, &mut watchers_touched);
        }
        for w in watchers_touched {
            w.notify();
        }
        Ok(())
    }

    // inotify_linux.go:278
    fn handle_event(&self, wd: i32, mask: u32, name: &str, touched: &mut Vec<Arc<DirWatch>>) {
        let _base = self.base.mu.lock().unwrap();
        let mut subs = self.subscriptions.lock().unwrap();
        let list = subs.get(&wd).cloned().unwrap_or_default();
        for s in &list {
            if self.handle_subscription(&mut subs, mask, name, s) {
                touch(touched, &s.dir_watch);
            }
        }
    }

    // inotify_linux.go:289
    fn handle_subscription(
        &self,
        subs: &mut FxHashMap<i32, Vec<InotifySubscription>>,
        mask: u32,
        name: &str,
        sub: &InotifySubscription,
    ) -> bool {
        let w = &sub.dir_watch;
        let mut path = sub.path.clone();
        let mut watch_path = sub.watch_path.clone();
        let is_dir = mask & libc::IN_ISDIR != 0;
        if !name.is_empty() {
            path = format!("{path}/{name}");
            watch_path = format!("{watch_path}/{name}");
        }

        // tsrs-only (`set_write_settling`): a close has no event of its own; it releases the callbacks.
        if mask & libc::IN_CLOSE_WRITE != 0 {
            w.write_finished(&path);
            return false;
        }
        if mask & (libc::IN_CREATE | libc::IN_MOVED_TO) != 0 {
            w.events.create(&path);
            if mask & libc::IN_CREATE != 0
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
        } else if mask & libc::IN_MODIFY != 0 {
            w.events.update(&path);
            if crate::watcher::write_settling() {
                w.write_started(&path);
            }
        } else if mask
            & (libc::IN_DELETE | libc::IN_DELETE_SELF | libc::IN_MOVED_FROM | libc::IN_MOVE_SELF)
            != 0
        {
            let is_self_event = mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0;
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
                        let _ = self.inotify().and_then(|fd| inotify::remove_watch(&*fd, wd));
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
fn watch_mask() -> u32 {
    if crate::watcher::write_settling() {
        INOTIFY_MASK | libc::IN_CLOSE_WRITE
    } else {
        INOTIFY_MASK
    }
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

    // inotify_linux.go:84
    fn start(self: Arc<Self>) -> Result<(), Error> {
        // The read end outlives the write end, so shutdown never writes to a pipe nobody can read.
        let result = std::io::pipe()
            .map_err(|err| Error::new(format!("unable to open pipe: {err}")))
            .and_then(|(reader, writer)| {
                *self.pipe_writer.lock().unwrap() = Some(writer);
                let result = self.run_loop(&reader);
                self.close_fds();
                result
            });
        *self.ended.lock().unwrap() = true;
        self.ended_cv.notify_all();
        result
    }

    // inotify_linux.go:154
    fn shutdown(&self) {
        {
            let writer = self.pipe_writer.lock().unwrap();
            let Some(mut writer) = writer.as_ref() else {
                return;
            };
            let _ = writer.write(b"X");
        }
        let ended = self.ended.lock().unwrap();
        let _ended = self.ended_cv.wait_while(ended, |e| !*e).unwrap();
    }

    // inotify_linux.go:168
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

    // inotify_linux.go:399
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
                if let Err(err) = self.inotify().and_then(|fd| inotify::remove_watch(&*fd, wd))
                    && first_err.is_none()
                {
                    let err = from_errno(err);
                    first_err =
                        Some(Error::wrap(format!("unable to remove dirWatch: {err}"), &err));
                }
                subs.remove(&wd);
            }
        }
        first_err.map_or(Ok(()), Err)
    }
}
