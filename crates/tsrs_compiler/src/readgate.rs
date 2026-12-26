//! Limits how many workers of the parallel load read files at the same time, without making a worker wait
//! (notes/perf-macos-read-gate.md).
//!
//! On macOS, opening files gets slower past about four threads: ten threads need twice as long as four for the same
//! files. A worker that finds `READERS` others reading leaves its file in a queue and goes on with other work, which is
//! mostly parsing what has been read. The readers take the queued files, so nothing is left behind.

use std::collections::VecDeque;
use std::sync::Mutex;

/// Files go through the gate only while more than this many wait to be loaded, as below a barrel file.
///
/// With less to do the workers that leave their read to others run out of work, and small projects loaded about 1 ms slower.
pub const MIN_BACKLOG: usize = 512;

/// Workers that read at once. Of 2, 3, 4 and 6, 3 loaded mui-docs fastest on a 10-core M4.
pub const READERS: usize = 3;

pub struct ReadGate<T> {
    state: Mutex<State<T>>,
}

struct State<T> {
    readers: usize,
    waiting: VecDeque<T>,
}

impl<T> Default for ReadGate<T> {
    fn default() -> Self {
        ReadGate { state: Mutex::new(State { readers: 0, waiting: VecDeque::new() }) }
    }
}

impl<T> ReadGate<T> {
    /// `None` where concurrent reads were not measured to slow each other down.
    pub(crate) fn for_this_system() -> Option<Self> {
        cfg!(target_os = "macos").then(Self::default)
    }

    /// Reads `job` and then the jobs that queued up meanwhile, or queues `job` for a current reader. `hand_off` gets every
    /// job read but the last one, which is returned for the caller to go on with.
    pub fn submit<R>(
        &self,
        mut job: T,
        read: impl Fn(&T) -> R,
        hand_off: impl Fn(T, R),
    ) -> Option<(T, R)> {
        {
            let mut state = self.state.lock().unwrap();
            if state.readers == READERS {
                state.waiting.push_back(job);
                return None;
            }
            state.readers += 1;
        }
        loop {
            let result = read(&job);
            // Leaving and queueing happen under one lock, so a job is never queued after the last reader left.
            let next = {
                let mut state = self.state.lock().unwrap();
                let next = state.waiting.pop_front();
                if next.is_none() {
                    state.readers -= 1;
                }
                next
            };
            let Some(next) = next else {
                return Some((job, result));
            };
            hand_off(std::mem::replace(&mut job, next), result);
        }
    }
}
