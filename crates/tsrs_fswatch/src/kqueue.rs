// kqueue.go: kqueue backend (macOS, FreeBSD, OpenBSD, NetBSD, DragonFlyBSD)
//
// Uses the kernel's kqueue/kevent mechanism to watch individual files and
// directories via EVFILT_VNODE. Unlike inotify, kqueue requires an open file
// descriptor per watched path, not just per directory. On macOS, O_EVTONLY
// opens files for event monitoring only; on other BSDs, O_RDONLY is used.
//
// Event dispatch (on the start thread):
//   - NOTE_WRITE on a directory → compareDir: re-read the directory from
//     disk, diff against the in-memory tree, emit update events for new
//     entries (opening + watching them) and delete events for removed ones
//     (closing their fds).
//   - NOTE_DELETE / NOTE_RENAME / NOTE_REVOKE → close the stale fd. For a
//     pure NOTE_DELETE on a file, tryRewatchLocked checks whether the path
//     was immediately recreated (atomic-save pattern) and emits update
//     instead of delete if so. Otherwise emit delete and remove from the
//     tree.
//   - NOTE_WRITE / NOTE_ATTRIB / NOTE_EXTEND on a file → emit update.
//
// Shutdown:
//   Write a byte to pipe[1] → kevent sees the pipe fd → loop exits →
//   close all tracked fds, the kqueue fd, and the pipe.
//
// Representation: Go's `*dirEntry` values are shared between a subscription's entries map and `fdToEntry`. Here
// every subscription's entries map lives in `kqState.entry_maps` (keyed by a map id; all subscriptions created by
// one `subscribe` share the map, as in Go), `entries_by_watch` maps a watch to its map id, and `fd_to_entry` maps
// an fd to (map id, path). An entry is identified by its (map id, path), where Go compares `*dirEntry` pointers.

use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::walkdir_unix::walk_dir;
use crate::watcher::{
    DirWatch, DwKey, Error, PlatformWatcher, WatcherBase, WatcherImpl,
    err_watched_directory_removed,
};

// kqueue.go:85
// openForEvents opens a path for kqueue event monitoring. On darwin, O_EVTONLY
// opens the file for event notification without granting read access. On other
// BSDs, falls back to O_RDONLY.
fn open_for_events(path: &str) -> Result<i32, Error> {
    #[cfg(target_os = "macos")]
    let flags = libc::O_EVTONLY;
    #[cfg(not(target_os = "macos"))]
    let flags = libc::O_RDONLY;
    let cpath = std::ffi::CString::new(path).map_err(|_| Error::from_errno(libc::EINVAL))?;
    // SAFETY: `cpath` is NUL-terminated and outlives the call.
    let fd = unsafe { libc::open(cpath.as_ptr(), flags) };
    if fd < 0 {
        return Err(Error::from_io(std::io::Error::last_os_error()));
    }
    Ok(fd)
}

// tsrs-only: kqueue needs a descriptor per watched file and directory, and macOS starts a process with a soft limit of
// 256. Go's runtime raises the soft RLIMIT_NOFILE to the hard limit at startup (capped at kern.maxfilesperproc on
// macOS), so tsgo has room; a Rust process does not, and the watch ran out after 256 files. Raised the same way when
// the backend starts.
fn raise_open_file_limit() {
    static RAISED: std::sync::Once = std::sync::Once::new();
    RAISED.call_once(|| {
        let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `lim` is a live, writable rlimit out-parameter.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut lim) } != 0 {
            return;
        }
        let mut target = lim.rlim_max;
        #[cfg(target_os = "macos")]
        {
            let mut max_files: libc::c_int = 0;
            let mut len = std::mem::size_of::<libc::c_int>();
            let name = c"kern.maxfilesperproc";
            // SAFETY: `name` is NUL-terminated; `max_files` and `len` are live out-parameters of the sizes given.
            if unsafe {
                libc::sysctlbyname(
                    name.as_ptr(),
                    (&raw mut max_files).cast(),
                    &raw mut len,
                    std::ptr::null_mut(),
                    0,
                )
            } == 0
                && max_files > 0
            {
                target = target.min(max_files as libc::rlim_t);
            }
        }
        if target > lim.rlim_cur {
            lim.rlim_cur = target;
            // SAFETY: `lim` is a valid rlimit; failure leaves the old limit.
            unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const lim) };
        }
    });
}

// tsrs-only: out of descriptors. Go skips a file it cannot open, which here would stop watching it without a word.
fn is_out_of_descriptors(err: &Error) -> bool {
    err.is_errno(libc::EMFILE) || err.is_errno(libc::ENFILE)
}

fn err_out_of_descriptors(path: &str, err: &Error) -> Error {
    Error::wrap(
        format!(
            "fswatch: kqueue: cannot watch {path}: {err} (each watched file needs a descriptor; raise the limit with `ulimit -n`)"
        ),
        err,
    )
}

pub fn close_fd(fd: i32) {
    // SAFETY: closing an fd this backend opened and still tracks.
    unsafe { libc::close(fd) };
}

fn new_kevent(fd: i32, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    // SAFETY: `kevent` is a plain C struct; all-zero is a valid value.
    let mut ev: libc::kevent = unsafe { std::mem::zeroed() };
    ev.ident = fd as _;
    ev.filter = filter as _;
    ev.flags = flags as _;
    ev.fflags = fflags as _;
    ev
}

// Go `unix.Kevent(kq, changes, nil, nil)`.
fn kevent_register(kq: i32, ev: &libc::kevent) -> Result<(), Error> {
    // SAFETY: one valid change, no event list.
    let r = unsafe { libc::kevent(kq, ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    if r < 0 {
        return Err(Error::from_io(std::io::Error::last_os_error()));
    }
    Ok(())
}

// dirEntry tracks a watched path for kqueue's fd↔path mapping.
#[derive(Clone)]
pub struct DirEntry {
    pub path: String,
    pub watch_path: String,
    pub is_dir: bool,
    pub state: Option<i32>, // owns the current open fd, or None after it is closed
    pub identity: KqueueIdentity,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct KqueueIdentity {
    pub device: u64,
    pub inode: u64,
}

// The native device number type differs across kqueue platforms; callers convert it with `as u64`, as Go's
// generic conversion does.
pub fn new_kqueue_identity(device: u64, inode: u64) -> KqueueIdentity {
    KqueueIdentity { device, inode }
}

// kqueueVnodeFflags lists the file and directory changes each watch reports.
pub const KQUEUE_VNODE_FFLAGS: u32 = libc::NOTE_DELETE
    | libc::NOTE_WRITE
    | libc::NOTE_EXTEND
    | libc::NOTE_ATTRIB
    | libc::NOTE_RENAME
    | libc::NOTE_REVOKE;

pub type EntriesID = u64;

#[derive(Clone)]
pub struct KqueueSubscription {
    pub dir_watch: Arc<DirWatch>,
    pub path: String,
    pub entries: EntriesID,
}

#[derive(Default)]
pub struct KqState {
    pub subs_by_path: FxHashMap<String, Vec<KqueueSubscription>>, // multimap<path, sub>
    pub fd_to_entry: FxHashMap<i32, (EntriesID, String)>,
    pub entries_by_watch: FxHashMap<DwKey, EntriesID>,
    pub entry_maps: FxHashMap<EntriesID, FxHashMap<String, DirEntry>>,
}

pub struct KqueueBackend {
    base: WatcherBase,

    pub mu: Mutex<KqState>, // local lock for kqueue-specific maps
    pub kq: AtomicI32,
    // pipeFDs[0] is read in the start thread only. pipeFDs[1] is written
    // by shutdown (any thread) to wake the loop, so it lives in
    // pipeWriteFD with a sentinel of -1 once closed.
    pipe_read_fd: AtomicI32,
    pipe_write_fd: AtomicI32,
    ended: Mutex<bool>,
    ended_cv: Condvar,
    next_id: AtomicU64,
}

// kqueue.go:144 (init)
pub(crate) fn init(mut w: PlatformWatcher) -> PlatformWatcher {
    w.factory = Some(|| Arc::new(new_kqueue_backend()) as Arc<dyn WatcherImpl>);
    w
}

// kqueue.go:148
pub fn new_kqueue_backend() -> KqueueBackend {
    KqueueBackend {
        base: WatcherBase::default(),
        mu: Mutex::new(KqState::default()),
        kq: AtomicI32::new(-1),
        pipe_read_fd: AtomicI32::new(-1),
        pipe_write_fd: AtomicI32::new(-1),
        ended: Mutex::new(false),
        ended_cv: Condvar::new(),
        next_id: AtomicU64::new(1),
    }
}

impl KqueueBackend {
    pub fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn run_loop(&self) -> Result<(), Error> {
        // SAFETY: plain syscall.
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return Err(Error::new(format!(
                "unable to open kqueue: {}",
                std::io::Error::last_os_error()
            )));
        }
        self.kq.store(kq, Ordering::SeqCst);

        let mut pipe_fds = [-1i32; 2];
        // SAFETY: `pipe_fds` has room for two fds.
        if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } < 0 {
            return Err(Error::new(format!(
                "unable to open pipe: {}",
                std::io::Error::last_os_error()
            )));
        }
        self.pipe_read_fd.store(pipe_fds[0], Ordering::SeqCst);
        self.pipe_write_fd.store(pipe_fds[1], Ordering::SeqCst);

        // Watch the read side of the pipe so we can break the loop on shutdown.
        let pipe_ev = new_kevent(pipe_fds[0], libc::EVFILT_READ, libc::EV_ADD | libc::EV_CLEAR, 0);
        if let Err(err) = kevent_register(kq, &pipe_ev) {
            return Err(Error::new(format!("unable to watch pipe: {err}")));
        }

        self.base.notify_started();

        // SAFETY: zeroed kevent structs are valid.
        let mut events: Vec<libc::kevent> = vec![unsafe { std::mem::zeroed() }; 128];
        let mut watchers_touched = Touched::default();
        loop {
            // SAFETY: `events` has room for `events.len()` results.
            let n = unsafe {
                libc::kevent(
                    kq,
                    std::ptr::null(),
                    0,
                    events.as_mut_ptr(),
                    events.len() as i32,
                    std::ptr::null(),
                )
            };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(Error::new(format!("kevent error: {err}")));
            }

            let mut stop = false;
            for ev in &events[..n as usize] {
                let mut fflags = ev.fflags;
                let flags = ev.flags;
                let fd = ev.ident as i32;
                if fd == pipe_fds[0] {
                    stop = true;
                    break;
                }

                // EV_ERROR indicates kevent couldn't apply a changelist
                // entry or that the kernel rejected the registration.
                if flags & libc::EV_ERROR != 0 {
                    continue;
                }

                let st = self.mu.lock().unwrap();
                let entry = st.fd_to_entry.get(&fd).and_then(|(map, path)| {
                    st.entry_maps.get(map).and_then(|m| m.get(path)).map(|e| (*map, e.clone()))
                });
                drop(st);
                let Some((map_id, entry)) = entry else {
                    continue;
                };

                if fflags & libc::NOTE_WRITE != 0 && entry.is_dir {
                    self.compare_dir(fd, &entry.path, &mut watchers_touched);
                    // NOTE_WRITE on a dir already ran compareDir above.
                    // On DragonFlyBSD, rename-over coalesces NOTE_DELETE
                    // with NOTE_WRITE on the parent directory (rather than
                    // firing NOTE_DELETE on the replaced file's fd).
                    // Skip handleFileEvent so we don't misinterpret the
                    // coalesced NOTE_DELETE as the directory itself being
                    // removed.
                    fflags &= !libc::NOTE_DELETE;
                }
                if fflags & !libc::NOTE_WRITE != 0 || !entry.is_dir {
                    self.handle_file_event(fflags, map_id, &entry.path, &mut watchers_touched);
                }
            }

            watchers_touched.notify_all();
            if stop {
                break;
            }
        }
        Ok(())
    }

    // kqueue.go:255
    fn close_fds(&self) {
        let r = self.pipe_read_fd.swap(-1, Ordering::SeqCst);
        if r >= 0 {
            close_fd(r);
        }
        let w = self.pipe_write_fd.swap(-1, Ordering::SeqCst);
        if w >= 0 {
            close_fd(w);
        }
        let kq = self.kq.swap(-1, Ordering::SeqCst);
        if kq >= 0 {
            close_fd(kq);
        }
    }

    // kqueue.go:270
    pub fn close_subscriptions(&self) {
        let mut st = self.mu.lock().unwrap();
        let mut entry_maps = std::mem::take(&mut st.entry_maps);
        let watched: Vec<EntriesID> = st.entries_by_watch.values().copied().collect();
        for map_id in watched {
            if let Some(entries) = entry_maps.get_mut(&map_id) {
                st.cleanup_entries_locked(entries);
            }
        }
        st.subs_by_path = FxHashMap::default();
        st.fd_to_entry = FxHashMap::default();
        st.entries_by_watch = FxHashMap::default();
    }

    // kqueue.go:290
    fn handle_file_event(
        &self,
        fflags: u32,
        map_id: EntriesID,
        entry_path: &str,
        touched: &mut Touched,
    ) {
        let mut st = self.mu.lock().unwrap();
        let Some(entry) = st.entry_maps.get(&map_id).and_then(|m| m.get(entry_path)).cloned()
        else {
            return;
        };
        if entry.state.is_none() {
            return;
        }
        let subs = st.find_subscriptions_locked(entry_path);

        if fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_REVOKE) != 0 {
            // Close the stale fd; the watched inode is gone.
            st.close_entry_locked(map_id, entry_path);

            let mut recreated = false;
            if fflags & libc::NOTE_DELETE != 0
                && fflags & (libc::NOTE_RENAME | libc::NOTE_REVOKE) == 0
                && !entry.is_dir
            {
                recreated = self.try_rewatch_locked(&mut st, map_id, entry_path);
            }
            if !recreated {
                st.remove_path_locked(map_id, &entry, touched);
                return;
            }
            for sub in &subs {
                touched.touch(&sub.dir_watch);
                sub.dir_watch.events.update(&sub.path);
            }
            return;
        }

        // tsrs-only (`set_write_settling`): kqueue reports a save's truncation at once, before its data; an empty file
        // holds the callbacks until an event shows it written (see fsevents_darwin.rs).
        #[cfg(target_os = "macos")]
        let being_written = (crate::watcher::write_settling()
            && !entry.is_dir
            && fflags & (libc::NOTE_WRITE | libc::NOTE_ATTRIB | libc::NOTE_EXTEND) != 0)
            .then(|| {
                std::fs::metadata(&entry.watch_path).is_ok_and(|m| m.is_file() && m.len() == 0)
            });
        for sub in &subs {
            touched.touch(&sub.dir_watch);
            if fflags & (libc::NOTE_WRITE | libc::NOTE_ATTRIB | libc::NOTE_EXTEND) != 0 {
                #[cfg(target_os = "macos")]
                match being_written {
                    Some(true) => sub.dir_watch.write_started(&sub.path),
                    Some(false) => sub.dir_watch.write_finished(&sub.path),
                    None => {}
                }
                sub.dir_watch.events.update(&sub.path);
            }
        }
    }

    // kqueue.go:367
    // tryRewatchLocked checks whether a deleted path was immediately recreated
    // with the same type. If so, it opens a new fd, registers a kqueue watch,
    // and returns true. The caller should emit update instead of delete.
    fn try_rewatch_locked(&self, st: &mut KqState, map_id: EntriesID, path: &str) -> bool {
        let KqState { entry_maps, fd_to_entry, .. } = st;
        let Some(entry) = entry_maps.get_mut(&map_id).and_then(|m| m.get_mut(path)) else {
            return false;
        };
        let Ok(md) = std::fs::symlink_metadata(&entry.watch_path) else {
            return false;
        };

        // Only fast-path when the recreated path has the same type;
        // a file→dir change needs a full tree rebuild via compareDir.
        let new_is_dir = md.is_dir();
        if new_is_dir != entry.is_dir {
            return false;
        }

        self.open_entry_locked(fd_to_entry, map_id, entry).is_ok()
    }

    // kqueue.go:383
    fn open_entry_locked(
        &self,
        fd_to_entry: &mut FxHashMap<i32, (EntriesID, String)>,
        map_id: EntriesID,
        entry: &mut DirEntry,
    ) -> Result<(), Error> {
        let fd = open_for_events(&entry.watch_path)?;
        let identity = match fstat(fd) {
            Ok(identity) => identity,
            Err(err) => {
                close_fd(fd);
                return Err(err);
            }
        };
        let ev = new_kevent(
            fd,
            libc::EVFILT_VNODE,
            libc::EV_ADD | libc::EV_CLEAR | libc::EV_ENABLE,
            KQUEUE_VNODE_FFLAGS,
        );
        if let Err(err) = kevent_register(self.kq.load(Ordering::SeqCst), &ev) {
            close_fd(fd);
            return Err(err);
        }
        entry.state = Some(fd);
        entry.identity = identity;
        fd_to_entry.insert(fd, (map_id, entry.path.clone()));
        Ok(())
    }

    // kqueue.go:492
    // watchPathLocked registers an entry while b.mu is held.
    fn watch_path_locked(
        &self,
        st: &mut KqState,
        w: &Arc<DirWatch>,
        path: &str,
        map_id: EntriesID,
    ) -> bool {
        let KqState { entry_maps, fd_to_entry, subs_by_path, .. } = st;
        let Some(entry) = entry_maps.get_mut(&map_id).and_then(|m| m.get_mut(path)) else {
            return false;
        };
        let sub = KqueueSubscription {
            dir_watch: Arc::clone(w),
            path: path.to_string(),
            entries: map_id,
        };
        if entry.state.is_none()
            && let Err(err) = self.open_entry_locked(fd_to_entry, map_id, entry)
        {
            if is_out_of_descriptors(&err) {
                w.events.set_error(err_out_of_descriptors(&entry.watch_path, &err));
            }
            return false;
        }
        subs_by_path.entry(path.to_string()).or_default().push(sub);
        true
    }

    // kqueue.go:510
    // compareDir mirrors `kqueueBackend::compareDir`. Triggered when a watched
    // directory has NOTE_WRITE: list the dir, diff against the tree, emit
    // create/remove events.
    fn compare_dir(&self, _fd: i32, path: &str, touched: &mut Touched) -> bool {
        struct DiskSnapshot {
            entries: Vec<(String, bool)>,
            current_display_paths: rustc_hash::FxHashSet<String>,
        }

        let mut st = self.mu.lock().unwrap();
        let subs = st.find_subscriptions_locked(path);

        // For non-recursive subscriptions, only compareDir on the root dir.
        // NOTE_WRITE on a child dir means something changed inside it, but
        // non-recursive mode shouldn't report those changes. Emit an update
        // for the child dir itself (its metadata changed) and return.
        let mut filtered_subs = Vec::new();
        for s in subs {
            if !s.dir_watch.recursive && path != s.dir_watch.dir {
                s.dir_watch.events.update(path);
                touched.touch(&s.dir_watch);
            } else {
                filtered_subs.push(s);
            }
        }
        if filtered_subs.is_empty() {
            return true;
        }
        let subs = filtered_subs;

        let dir_start = format!("{path}/");
        let mut snapshots: FxHashMap<String, Arc<DiskSnapshot>> = FxHashMap::default();

        // Each subscription has its own entries map (built in subscribe).
        // Multiple subs at the same path arise from multiple dirWatches
        // covering overlapping subtrees; their maps are always distinct, so
        // we iterate subs directly rather than trying to dedup by map identity.
        for sub in &subs {
            let Some(base_entry) =
                st.entry_maps.get(&sub.entries).and_then(|m| m.get(path)).cloned()
            else {
                continue;
            };
            let watch_path = base_entry.watch_path;
            let watch_dir_start = format!("{watch_path}/");

            let snapshot = if let Some(s) = snapshots.get(&watch_path) {
                Arc::clone(s)
            } else {
                let Ok(disk_entries) = read_entries(&watch_path) else {
                    continue;
                };
                let current_display_paths =
                    disk_entries.iter().map(|(name, _)| format!("{dir_start}{name}")).collect();
                let s = Arc::new(DiskSnapshot { entries: disk_entries, current_display_paths });
                snapshots.insert(watch_path, Arc::clone(&s));
                s
            };

            let map_id = sub.entries;
            for (name, ent_is_dir) in &snapshot.entries {
                let full_path = format!("{dir_start}{name}");
                let full_watch_path = format!("{watch_dir_start}{name}");

                let existing = st.entry_maps.get(&map_id).and_then(|m| m.get(&full_path)).cloned();
                if let Some(existing) = existing {
                    let mut existing_state = existing.state;
                    if let Some(fd) = existing.state {
                        // Check if the fd still refers to the same inode as
                        // the path on disk. On DragonFlyBSD, rename-over
                        // doesn't fire NOTE_DELETE on the replaced file's fd,
                        // leaving a stale entry whose fd points to the old
                        // (now unlinked) inode.
                        // Event descriptors follow symlinks. Use the link's
                        // own identity only when its target cannot be resolved.
                        let path_st = std::fs::metadata(&full_watch_path)
                            .or_else(|_| std::fs::symlink_metadata(&full_watch_path));
                        if let (Ok(fd_st), Ok(path_st)) = (fstat(fd), path_st) {
                            use std::os::unix::fs::MetadataExt;
                            if fd_st != new_kqueue_identity(path_st.dev(), path_st.ino()) {
                                // Inode changed: path was replaced.
                                st.remove_path_locked(map_id, &existing, touched);
                                if let Some(m) = st.entry_maps.get_mut(&map_id) {
                                    let mut existing = existing.clone();
                                    existing.state = None;
                                    existing.is_dir = *ent_is_dir;
                                    m.insert(full_path.clone(), existing);
                                }
                                existing_state = None;
                            }
                        }
                    }
                    if existing_state.is_some() {
                        continue;
                    }
                    // Entry exists but fd is stale: the file was replaced.
                    // Re-watch it and emit an update.
                    if !self.watch_path_locked(&mut st, &sub.dir_watch, &full_path, map_id) {
                        continue;
                    }
                    sub.dir_watch.events.create(&full_path);
                    touched.touch(&sub.dir_watch);
                    if *ent_is_dir && sub.dir_watch.recursive {
                        self.walk_new_subtree_locked(&mut st, sub, map_id, &full_watch_path);
                    }
                    continue;
                }
                let e = DirEntry {
                    path: full_path.clone(),
                    watch_path: full_watch_path.clone(),
                    is_dir: *ent_is_dir,
                    state: None,
                    identity: KqueueIdentity::default(),
                };
                st.entry_maps.entry(map_id).or_default().insert(full_path.clone(), e);
                if !self.watch_path_locked(&mut st, &sub.dir_watch, &full_path, map_id) {
                    if let Some(m) = st.entry_maps.get_mut(&map_id) {
                        m.remove(&full_path);
                    }
                    continue;
                }
                sub.dir_watch.events.create(&full_path);
                touched.touch(&sub.dir_watch);

                // For recursive subscriptions, walk into the new directory
                // to catch pre-populated subdirectories (e.g. a directory
                // tree moved into the watched area).
                if *ent_is_dir && sub.dir_watch.recursive {
                    self.walk_new_subtree_locked(&mut st, sub, map_id, &full_watch_path);
                }
            }

            // Detect removals: entries directly under dirStart that no longer
            // exist on disk.
            let mut to_remove = Vec::new();
            if let Some(m) = st.entry_maps.get(&map_id) {
                // stale children are removed from disjoint subtrees and from per-path event entries; Go ranges the map too
                to_remove.extend(m.keys().filter_map(|p| {
                    let rest = p.strip_prefix(&dir_start)?;
                    if rest.contains('/') {
                        return None;
                    }
                    if snapshot.current_display_paths.contains(p) {
                        return None;
                    }
                    Some(p.clone())
                }));
            }
            for p in to_remove {
                if let Some(removed) = st.entry_maps.get(&map_id).and_then(|m| m.get(&p)).cloned() {
                    st.remove_path_locked(map_id, &removed, touched);
                }
            }
        }
        true
    }

    // The `walkDir(fullWatchPath, true, ...)` closures of compareDir.
    fn walk_new_subtree_locked(
        &self,
        st: &mut KqState,
        sub: &KqueueSubscription,
        map_id: EntriesID,
        full_watch_path: &str,
    ) {
        let mut found = Vec::new();
        let _ = walk_dir(full_watch_path, true, &mut |p, p_is_dir| {
            if p == full_watch_path {
                return Ok(()); // already handled above
            }
            found.push((p.to_string(), p_is_dir));
            Ok(())
        });
        for (p, p_is_dir) in found {
            let display_path = sub.dir_watch.display_path(&p);
            let e = DirEntry {
                path: display_path.clone(),
                watch_path: p,
                is_dir: p_is_dir,
                state: None,
                identity: KqueueIdentity::default(),
            };
            st.entry_maps.entry(map_id).or_default().insert(display_path.clone(), e);
            sub.dir_watch.events.create(&display_path);
            self.watch_path_locked(st, &sub.dir_watch, &display_path, map_id);
        }
    }
}

// Go `touched map[*dirWatch]struct{}`: the watches an event batch changed, notified once each after the batch, in
// the order they were first touched. An ancestor's removal touches every watch under it, once per removed path, so a
// touch must not scan the watches already touched.
#[derive(Default)]
struct Touched {
    order: Vec<Arc<DirWatch>>,
    seen: FxHashSet<DwKey>,
}

impl Touched {
    fn touch(&mut self, w: &Arc<DirWatch>) {
        if self.seen.insert(DwKey(Arc::clone(w))) {
            self.order.push(Arc::clone(w));
        }
    }

    fn notify_all(&mut self) {
        self.seen.clear();
        for w in self.order.drain(..) {
            w.notify();
        }
    }
}

// Identity of an open fd (Go `unix.Fstat` + `newKqueueIdentity`).
fn fstat(fd: i32) -> Result<KqueueIdentity, Error> {
    // SAFETY: zeroed `stat` is a valid out-parameter; `fd` is an fd this backend owns.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `st` is a live, writable `stat` out-parameter for the call; `fd` is an fd this backend owns.
    if unsafe { libc::fstat(fd, &raw mut st) } != 0 {
        return Err(Error::from_io(std::io::Error::last_os_error()));
    }
    Ok(new_kqueue_identity(st.st_dev as u64, st.st_ino as u64))
}

impl KqState {
    pub fn set_entry_state(&mut self, map_id: EntriesID, path: &str, state: Option<i32>) {
        if let Some(e) = self.entry_maps.get_mut(&map_id).and_then(|m| m.get_mut(path)) {
            e.state = state;
        }
    }

    // kqueue.go:325
    // An ancestor's removal may be the only event the kernel reports. Clean
    // the affected trees, including entries without descriptors, but preserve
    // watches already attached to a replacement inode at the same path.
    fn remove_path_locked(
        &mut self,
        removed_map: EntriesID,
        removed: &DirEntry,
        touched: &mut Touched,
    ) {
        let root = removed.path.as_str();
        let prefix = format!("{root}/");
        let watches: Vec<(DwKey, EntriesID)> =
            self.entries_by_watch.iter().map(|(w, map_id)| (w.clone(), *map_id)).collect();
        for (key, map_id) in watches {
            let w = &key.0;
            let Some(entries) = self.entry_maps.get(&map_id) else {
                continue;
            };
            let mut affected = false;
            if let Some(entry) = entries.get(root) {
                affected = map_id == removed_map
                    || entry.state.is_none()
                    || entry.identity == removed.identity;
            } else if w.dir.starts_with(&prefix) {
                // A nested watch has no entry for the removed ancestor.
                // Its root fd still identifies whether it follows the
                // current path or belongs to the tree that moved away.
                affected = entries.get(&w.dir).is_none_or(|entry| {
                    use std::os::unix::fs::MetadataExt;
                    !std::fs::metadata(&entry.watch_path)
                        .is_ok_and(|st| entry.identity == new_kqueue_identity(st.dev(), st.ino()))
                });
            }
            if !affected {
                continue;
            }
            let paths: Vec<String> = entries
                .keys()
                .filter(|path| *path == root || path.starts_with(&prefix))
                .cloned()
                .collect();
            for path in paths {
                self.close_entry_locked(map_id, &path);
                self.remove_subs_for_entry_locked(&path, map_id);
                if let Some(entries) = self.entry_maps.get_mut(&map_id) {
                    entries.remove(&path);
                }
                w.events.remove(&path);
                touched.touch(w);
                if path == w.dir {
                    w.events.set_error(err_watched_directory_removed());
                    self.entries_by_watch.remove(&key);
                }
            }
            if !self.entries_by_watch.contains_key(&key) {
                self.entry_maps.remove(&map_id);
            }
        }
    }

    // kqueue.go:407
    pub fn close_entry_locked(&mut self, map_id: EntriesID, path: &str) {
        let Some(e) = self.entry_maps.get_mut(&map_id).and_then(|m| m.get_mut(path)) else {
            return;
        };
        if let Some(fd) = e.state.take() {
            close_fd(fd);
            self.fd_to_entry.remove(&fd);
        }
    }

    // kqueue.go:415
    // Go keeps the subscriptions whose entries map holds a different entry at path; a map holds the entry
    // (map id, path) only when it is that entry's own map.
    fn remove_subs_for_entry_locked(&mut self, path: &str, map_id: EntriesID) {
        let Some(list) = self.subs_by_path.get_mut(path) else {
            return;
        };
        list.retain(|s| s.entries != map_id);
        if list.is_empty() {
            self.subs_by_path.remove(path);
        }
    }

    // kqueue.go:431
    fn find_subscriptions_locked(&self, path: &str) -> Vec<KqueueSubscription> {
        self.subs_by_path.get(path).cloned().unwrap_or_default()
    }

    // kqueue.go:483
    // cleanupEntriesLocked closes fds for all entries that have been opened.
    // Called on subscribe failure to avoid fd leaks. Must be called under b.mu.
    fn cleanup_entries_locked(&mut self, entries: &mut FxHashMap<String, DirEntry>) {
        #[expect(
            clippy::iter_over_hash_type,
            reason = "closes every opened fd and drops its fd_to_entry key; Go ranges the map too"
        )]
        for e in entries.values_mut() {
            if let Some(fd) = e.state.take() {
                close_fd(fd);
                self.fd_to_entry.remove(&fd);
            }
        }
    }
}

// kqueue.go:672
// readEntries lists directory entries (excluding "." and "..") at path. (Go `os.ReadDir` sorts by name.)
fn read_entries(path: &str) -> Result<Vec<(String, bool)>, Error> {
    let mut out = Vec::new();
    out = (std::fs::read_dir(path).map_err(Error::from_io)?).try_fold(out, |mut out, ent| {
        let ent = ent.map_err(Error::from_io)?;
        let is_dir = ent.file_type().is_ok_and(|t| t.is_dir());
        out.push((ent.file_name().to_string_lossy().into_owned(), is_dir));
        Ok::<_, Error>(out)
    })?;
    out.sort();
    Ok(out)
}

impl WatcherImpl for KqueueBackend {
    fn base(&self) -> &WatcherBase {
        &self.base
    }

    // kqueue.go:163
    fn start(self: Arc<Self>) -> Result<(), Error> {
        raise_open_file_limit();
        let result = self.run_loop();
        self.close_subscriptions();
        self.close_fds();
        *self.ended.lock().unwrap() = true;
        self.ended_cv.notify_all();
        result
    }

    // kqueue.go:281
    fn shutdown(&self) {
        let fd = self.pipe_write_fd.load(Ordering::SeqCst);
        if fd < 0 {
            return;
        }
        // SAFETY: writing one byte from a live buffer to our own pipe.
        unsafe { libc::write(fd, b"X".as_ptr().cast::<libc::c_void>(), 1) };
        let ended = self.ended.lock().unwrap();
        let _ended = self.ended_cv.wait_while(ended, |e| !*e).unwrap();
    }

    // kqueue.go:440
    // subscribe mirrors `kqueueBackend::subscribe`. Called under watcherBase.mu
    // via watchAdd.
    fn subscribe(&self, w: &Arc<DirWatch>) -> Result<(), Error> {
        // Build the entries map without registering any watches or
        // subscriptions, so the event loop never sees a partially built map.
        let mut entries: FxHashMap<String, DirEntry> = FxHashMap::default();
        walk_dir(&w.physical_dir, w.recursive, &mut |watch_path, is_dir| {
            let path = w.display_path(watch_path);
            entries.insert(
                path.clone(),
                DirEntry {
                    path,
                    watch_path: watch_path.to_string(),
                    is_dir,
                    state: None,
                    identity: KqueueIdentity::default(),
                },
            );
            Ok(())
        })?;

        // Open fds, register kevents, and publish subscriptions under b.mu.
        let mut st = self.mu.lock().unwrap();
        let map_id = self.next_id();

        let paths: Vec<String> = entries.keys().cloned().collect();
        for path in paths {
            let entry = entries.get_mut(&path).unwrap();
            if let Err(err) = self.open_entry_locked(&mut st.fd_to_entry, map_id, entry) {
                if path == w.dir {
                    st.cleanup_entries_locked(&mut entries);
                    return Err(Error::wrap(format!("error watching {}: {}", w.dir, err), &err));
                }
                if is_out_of_descriptors(&err) {
                    let watch_path = entries[&path].watch_path.clone();
                    st.cleanup_entries_locked(&mut entries);
                    return Err(err_out_of_descriptors(&watch_path, &err));
                }
                entries.remove(&path);
            }
        }

        st.entries_by_watch.insert(DwKey(Arc::clone(w)), map_id);
        #[expect(
            clippy::iter_over_hash_type,
            reason = "one subscription per distinct path; Go ranges the map too"
        )]
        for path in entries.keys() {
            let sub = KqueueSubscription {
                dir_watch: Arc::clone(w),
                path: path.clone(),
                entries: map_id,
            };
            st.subs_by_path.entry(path.clone()).or_default().push(sub);
        }
        st.entry_maps.insert(map_id, entries);
        Ok(())
    }

    // kqueue.go:678
    // closeWatch mirrors `kqueueBackend::closeWatch`.
    fn close_watch(&self, w: &Arc<DirWatch>) -> Result<(), Error> {
        let mut st = self.mu.lock().unwrap();
        if let Some(map_id) = st.entries_by_watch.remove(&DwKey(Arc::clone(w))) {
            let paths: Vec<String> =
                st.entry_maps.get(&map_id).map_or_default(|m| m.keys().cloned().collect());
            for path in paths {
                st.close_entry_locked(map_id, &path);
                st.remove_subs_for_entry_locked(&path, map_id);
            }
            st.entry_maps.remove(&map_id);
        }
        Ok(())
    }
}
