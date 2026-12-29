//! A poll thread owns the queue and both ends of its wakeup pipe.
//! A watch operation can borrow the queue. Shutdown writes under the
//! same lock as teardown, so it cannot signal a reused descriptor.

#![forbid(unsafe_code)]

use super::watcher::Error;
use rustix::io::{self, Errno};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
pub struct WatchLoop {
    current: Mutex<Option<Arc<Descriptors>>>,
    ended: Condvar,
}

struct Descriptors {
    queue: OwnedFd,
    read: OwnedFd,
    write: OwnedFd,
}

struct Running<'a>(&'a WatchLoop);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        // The loop's local Arc is gone. Close the descriptors before
        // waking anyone waiting for shutdown, including on a poll error.
        let mut slot = self.0.current.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = None;
        self.0.ended.notify_all();
    }
}

impl WatchLoop {
    pub fn run(
        &self,
        queue: OwnedFd,
        (read, write): (OwnedFd, OwnedFd),
        poll: impl FnOnce(BorrowedFd<'_>, BorrowedFd<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut slot = self.current.lock().unwrap();
        if slot.is_some() {
            return Err(Error::from_errno(libc::EBUSY));
        }
        // Drop the local Arc before clearing the slot, even on unwind.
        let _running = Running(self);
        let descriptors = Arc::new(Descriptors { queue, read, write });
        *slot = Some(Arc::clone(&descriptors));
        drop(slot);
        poll(descriptors.queue.as_fd(), descriptors.read.as_fd())
    }

    pub fn with_queue<T>(
        &self,
        operation: impl FnOnce(BorrowedFd<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let slot = self.current.lock().unwrap();
        let descriptors = slot.as_ref().ok_or(Errno::BADF)?;
        operation(descriptors.queue.as_fd())
    }

    pub fn shutdown(&self) {
        let slot = self.current.lock().unwrap();
        let Some(active) = slot.as_ref() else { return };
        while io::write(&active.write, b"X") == Err(Errno::INTR) {}
        let _ended = self.ended.wait_while(slot, |s| s.is_some()).unwrap();
    }
}
