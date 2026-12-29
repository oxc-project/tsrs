// Port of windows.go: the ReadDirectoryChangesW backend, with overlapped (asynchronous) I/O. There is no shared event
// loop: each watch has its own thread, which reads changes from its own directory handle.
//
//   subscribe    opens the directory, starts the watch's thread and waits until its first read is armed, so every
//                change made after WatchDirectory returns is seen
//   run          waits for the read, arms the next one, then records the changes of the first (double buffering)
//   close_watch  cancels the read and waits for the thread, so the directory handle is closed when it returns
//
// Differences from Go:
//   - The first read is armed on the watch's thread, not the caller's: Windows cancels a thread's pending I/O when the
//     thread exits, which would end a watch made by a short-lived thread. (Go's scheduler keeps its threads.)
//   - `stopped` stays locked while a read is armed (the call returns at once), so that `stop` either sees the read and
//     cancels it or prevents it. Go cancels again from a helper goroutine per read.
//   - A watch that is not recursive has a smaller buffer (`DIRECTORY_BUF_SIZE`).
//   - Event paths have forward slashes (see `filepath_clean` in watcher.rs).

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_DIRECTORY, ERROR_INVALID_PARAMETER, ERROR_NOTIFY_ENUM_DIR,
    ERROR_OPERATION_ABORTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME,
    FILE_ACTION_RENAMED_OLD_NAME, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::CreateEventW;

use crate::watcher::{
    DirWatch, ERR_OVERFLOW, Error, PlatformWatcher, WatcherBase, WatcherImpl,
    err_watched_directory_removed, handle_watcher_error, join_path_suffix, write_settling,
};

const RECURSIVE_BUF_SIZE: usize = 1024 * 1024;
// tsrs-only: a pending read keeps its whole buffer in memory, and a program has hundreds of these watches. Go gives every
// watch 1 MB. A recursive watch needs that: with less, a burst of changes under long paths overflows.
const DIRECTORY_BUF_SIZE: usize = 128 * 1024;
const NETWORK_BUF_SIZE: usize = 64 * 1024;

const NOTIFY_CHANGE_FILTER: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
    | FILE_NOTIFY_CHANGE_DIR_NAME
    | FILE_NOTIFY_CHANGE_SIZE
    | FILE_NOTIFY_CHANGE_LAST_WRITE;

struct WindowsBackend {
    base: WatcherBase,
    // For the threads that report a failed watch.
    this: Weak<WindowsBackend>,
}

// windows.go:144
pub(crate) fn init(mut w: PlatformWatcher) -> PlatformWatcher {
    w.factory = Some(|| {
        Arc::<WindowsBackend>::new_cyclic(|this| WindowsBackend {
            base: WatcherBase::default(),
            this: Weak::clone(this),
        }) as Arc<dyn WatcherImpl>
    });
    w
}

impl WatcherImpl for WindowsBackend {
    fn base(&self) -> &WatcherBase {
        &self.base
    }

    // windows.go:156
    // start notifies that the watcherImpl is ready. Each watch owns
    // its own thread, so there's no shared event loop to start.
    fn start(self: Arc<Self>) -> Result<(), Error> {
        self.base.notify_started();
        Ok(())
    }

    // windows.go:446
    fn subscribe(&self, w: &Arc<DirWatch>) -> Result<(), Error> {
        let handle = open_directory(&w.physical_dir)
            .map_err(|err| Error::path_error("open", &w.physical_dir, os_error(&err)))?;
        let buf_size = if w.recursive { RECURSIVE_BUF_SIZE } else { DIRECTORY_BUF_SIZE };
        let sub = Arc::new(WindowsSubscription {
            backend: Weak::clone(&self.this),
            dir_watch: Arc::clone(w),
            handle: Arc::downgrade(&handle),
            state: Mutex::new(SubscriptionState { stopped: false, buf_size }),
            thread: Mutex::new(None),
        });
        let (armed, first_read) = channel();
        let runner = Arc::clone(&sub);
        let thread = std::thread::Builder::new()
            .name("fswatch-dir".to_string())
            .spawn(move || runner.run(&handle, &armed))
            .map_err(|err| Error::new(format!("fswatch: cannot start a watch thread: {err}")))?;
        if let Err(err) = first_read
            .recv()
            .unwrap_or_else(|_| Err(Error::new("fswatch: windows: missing initial read")))
        {
            // The thread is ending; it closes the directory handle.
            let _ = thread.join();
            return Err(err);
        }
        *sub.thread.lock().unwrap() = Some(thread);
        *w.state.lock().unwrap() = Some(sub);
        Ok(())
    }

    // windows.go:469
    // closeWatch signals the watch thread to stop and waits for it to finish;
    // that way the directory handle is guaranteed to be closed before this
    // returns, so a follow-on operation (e.g. immediately re-watching, deleting
    // the directory) sees a clean slate.
    fn close_watch(&self, w: &Arc<DirWatch>) -> Result<(), Error> {
        let state = w.state.lock().unwrap().take();
        if let Some(sub) = state.and_then(|s| s.downcast::<WindowsSubscription>().ok()) {
            sub.stop();
            let thread = sub.thread.lock().unwrap().take();
            if let Some(thread) = thread {
                let _ = thread.join();
            }
        }
        Ok(())
    }
}

fn os_error(err: &io::Error) -> i32 {
    err.raw_os_error().unwrap_or(0)
}

fn is_os_error(err: &io::Error, code: u32) -> bool {
    err.raw_os_error() == Some(code.cast_signed())
}

fn open_directory(dir: &str) -> io::Result<Arc<File>> {
    let handle = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
        .open(dir)?;
    if handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::from_raw_os_error(ERROR_DIRECTORY.cast_signed()));
    }
    Ok(Arc::new(handle))
}

struct WindowsSubscription {
    backend: Weak<WindowsBackend>,
    dir_watch: Arc<DirWatch>,
    // Owned by the watch's thread, which closes it once no read is in flight.
    handle: Weak<File>,
    state: Mutex<SubscriptionState>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

struct SubscriptionState {
    stopped: bool,
    buf_size: usize,
}

// An armed read. The kernel writes to `buf` and `overlapped` until the read completes, so both stay where they are on
// the heap, and dropping an unfinished read cancels it and waits.
struct WindowsRead {
    handle: Arc<File>,
    // u32: ReadDirectoryChangesW needs a DWORD-aligned buffer.
    buf: Vec<u32>,
    overlapped: Box<OVERLAPPED>,
    _event: OwnedHandle,
    pending: bool,
}

impl WindowsRead {
    fn new(handle: &Arc<File>, buf_size: usize, recursive: bool) -> io::Result<WindowsRead> {
        // SAFETY: null attributes and a null name are allowed; the event is manual-reset and starts unsignaled.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateEventW returned a new handle that nothing else owns.
        let owned_event = unsafe { OwnedHandle::from_raw_handle(event) };
        let mut read = WindowsRead {
            handle: Arc::clone(handle),
            buf: vec![0; buf_size / size_of::<u32>()],
            overlapped: Box::new(OVERLAPPED { hEvent: event, ..Default::default() }),
            _event: owned_event,
            pending: false,
        };
        // SAFETY: the handle is an open directory opened for overlapped I/O; the buffer has `buf_size` writable bytes;
        // buffer, OVERLAPPED and event live until the read completes (`wait`, or `drop`, which waits).
        let ok = unsafe {
            ReadDirectoryChangesW(
                read.handle.as_raw_handle(),
                read.buf.as_mut_ptr().cast(),
                buf_size as u32,
                i32::from(recursive),
                NOTIFY_CHANGE_FILTER,
                std::ptr::null_mut(),
                &raw mut *read.overlapped,
                None,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        read.pending = true;
        Ok(read)
    }

    // windows.go:262
    // Waits for the read to complete and returns the size of the changes in `buf`, in bytes.
    fn wait(&mut self) -> io::Result<usize> {
        let mut bytes = 0;
        // SAFETY: `overlapped` belongs to a read issued on this handle; `bytes` is a live out-parameter.
        let ok = unsafe {
            GetOverlappedResult(
                self.handle.as_raw_handle(),
                &raw const *self.overlapped,
                &raw mut bytes,
                1,
            )
        };
        let result = if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(bytes as usize) };
        self.pending = false;
        result
    }
}

impl Drop for WindowsRead {
    fn drop(&mut self) {
        if self.pending {
            // SAFETY: `overlapped` belongs to a read issued on this handle, which is still open.
            unsafe { CancelIoEx(self.handle.as_raw_handle(), &raw const *self.overlapped) };
            let _ = self.wait();
        }
    }
}

impl WindowsSubscription {
    // windows.go:227
    // None: the watch was stopped.
    fn begin_read(&self, handle: &Arc<File>) -> io::Result<Option<WindowsRead>> {
        let st = self.state.lock().unwrap();
        if st.stopped {
            return Ok(None);
        }
        WindowsRead::new(handle, st.buf_size, self.dir_watch.recursive).map(Some)
    }

    // windows.go:290
    // run is the per-watch thread. It loops on ReadDirectoryChangesW
    // until the watch is stopped or an unrecoverable error occurs.
    fn run(&self, handle: &Arc<File>, armed: &Sender<Result<(), Error>>) {
        let mut current = match self.begin_read(handle) {
            Ok(Some(read)) => read,
            Ok(None) => return,
            Err(err) => {
                let _ = armed.send(Err(failed_to_read_changes(&err)));
                return;
            }
        };
        let _ = armed.send(Ok(()));
        loop {
            let result = current.wait();
            if self.state.lock().unwrap().stopped {
                return;
            }
            if let Err(err) = &result
                && self.read_failed(err)
            {
                return;
            }
            let next = match self.begin_read(handle) {
                Ok(Some(read)) => read,
                Ok(None) => return,
                // Also when the directory is gone. The callbacks hear of it at once, without the debounce: a cycle that
                // the changes before it started could otherwise close the watch first and never learn that it ended.
                Err(err) => {
                    self.fatal(failed_to_read_changes(&err));
                    return;
                }
            };
            if let Ok(bytes) = result {
                record_changes(&self.dir_watch, &current.buf, bytes);
            }
            current = next;
        }
    }

    // windows.go:346 (processCompletion, for a read that failed)
    // Returns whether the watch ended.
    fn read_failed(&self, err: &io::Error) -> bool {
        if is_os_error(err, ERROR_OPERATION_ABORTED) {
            return true;
        }
        if is_os_error(err, ERROR_INVALID_PARAMETER) {
            // A network drive takes at most 64 KB. Go retries without end if that fails too.
            let mut st = self.state.lock().unwrap();
            if st.buf_size > NETWORK_BUF_SIZE {
                st.buf_size = NETWORK_BUF_SIZE;
                return false;
            }
        }
        if is_os_error(err, ERROR_NOTIFY_ENUM_DIR) {
            self.dir_watch.events.set_error(ERR_OVERFLOW.into());
            self.dir_watch.notify();
            return false;
        }
        if is_os_error(err, ERROR_ACCESS_DENIED) && self.directory_is_gone() {
            self.dir_watch.events.remove(&self.dir_watch.dir);
            self.dir_watch.events.set_error(err_watched_directory_removed());
            self.dir_watch.notify();
            self.stop();
            return true;
        }
        self.fatal(failed_to_read_changes(err));
        true
    }

    fn directory_is_gone(&self) -> bool {
        open_directory(&self.dir_watch.physical_dir).is_err()
    }

    // windows.go:424
    // fatal is invoked when the run thread hits an unrecoverable error.
    // handle_watcher_error calls close_watch, which waits for that thread:
    // calling it from there would deadlock, so another thread does.
    fn fatal(&self, err: Error) {
        if let Some(backend) = self.backend.upgrade() {
            let dir_watch = Arc::clone(&self.dir_watch);
            std::thread::Builder::new()
                .name("fswatch-error".to_string())
                .spawn(move || {
                    let backend: Arc<dyn WatcherImpl> = backend;
                    handle_watcher_error(&backend, &dir_watch, &err);
                })
                .expect("failed to spawn a thread");
        }
        self.stop();
    }

    // windows.go:430
    fn stop(&self) {
        let mut st = self.state.lock().unwrap();
        if st.stopped {
            return;
        }
        st.stopped = true;
        if let Some(handle) = self.handle.upgrade() {
            // Cancels the read in flight so that the thread's wait returns; the thread then closes the handle.
            // SAFETY: the handle is open; a null OVERLAPPED selects every read issued on it.
            unsafe { CancelIoEx(handle.as_raw_handle(), std::ptr::null()) };
        }
    }
}

fn failed_to_read_changes(err: &io::Error) -> Error {
    Error::new(format!("failed to read changes: {err}"))
}

/// Records the changes a read returned, `bytes` bytes of `FILE_NOTIFY_INFORMATION` records at the start of `buf`
/// (windows.go:346, processCompletion).
pub fn record_changes(w: &DirWatch, buf: &[u32], bytes: usize) {
    // A successful read of 0 bytes means the buffer was too small
    // to hold all the events
    if bytes == 0 {
        w.events.set_error(ERR_OVERFLOW.into());
        w.notify();
        return;
    }
    // A record: NextEntryOffset, Action and FileNameLength (in bytes), then the UTF-16 name; the next record is
    // DWORD-aligned.
    let mut rest = &buf[..bytes.div_ceil(size_of::<u32>()).min(buf.len())];
    while let [next_entry_offset, action, name_bytes, name @ ..] = rest {
        let name: Vec<u16> = name
            .iter()
            .flat_map(|&pair| [pair as u16, (pair >> 16) as u16])
            .take(*name_bytes as usize / size_of::<u16>())
            .collect();
        record_change(w, *action, &String::from_utf16_lossy(&name).replace('\\', "/"));
        if *next_entry_offset == 0 {
            break;
        }
        rest = rest.get(*next_entry_offset as usize / size_of::<u32>()..).unwrap_or_default();
    }
    w.notify();
}

// windows.go:391
fn record_change(w: &DirWatch, action: u32, name: &str) {
    let path = join_path_suffix(&w.dir, name);
    match action {
        FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME => {
            if write_settling() {
                let metadata = std::fs::symlink_metadata(join_path_suffix(&w.physical_dir, name));
                settle(w, &path, metadata.ok().as_ref());
            }
            // Always emit the event, even if the file is already gone by the
            // time we look it up. The kernel told us it was added, and a
            // subsequent REMOVED needs to find this entry in the eventList so
            // the create+delete pair coalesces away.
            w.events.create(&path);
        }
        FILE_ACTION_MODIFIED => {
            let metadata = std::fs::symlink_metadata(join_path_suffix(&w.physical_dir, name)).ok();
            if write_settling() {
                settle(w, &path, metadata.as_ref());
            }
            if metadata.is_some_and(|m| m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY == 0) {
                w.events.update(&path);
            }
        }
        FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME => {
            let seq = w.events.remove_and_get_sequence(&path);
            if w.terminate_callbacks_for_deleted_root(&path, seq, &err_watched_directory_removed())
            {
                w.notify();
            }
            if write_settling() {
                w.write_finished(&path);
            }
        }
        _ => {}
    }
}

// tsrs-only (`set_write_settling`): Windows does not report that a writer closed a file. As with FSEvents, a file that
// is empty when its event arrives counts as being written (a save truncates the file, then writes it) until an event
// shows it non-empty or removed.
fn settle(w: &DirWatch, path: &str, metadata: Option<&std::fs::Metadata>) {
    if metadata.is_some_and(|m| m.is_file() && m.len() == 0) {
        w.write_started(path);
    } else {
        w.write_finished(path);
    }
}
