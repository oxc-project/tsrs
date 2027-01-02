// Go `time.AfterFunc` / `(*time.Timer).Reset` / `Stop` (no Go file: docs/LSP.md "Threading model" maps Go's
// timers to one timer thread with a deadline heap). Callbacks run on the background workers (Go: each in its own
// goroutine), so a slow callback does not delay other timers. Without threads (`tsrs_core::NO_THREADS`) the host calls
// `run_expired_timers` between requests.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;

use super::queue::go;

type Callback = Arc<dyn Fn() + Send + Sync>;

struct TimerState {
    heap: BinaryHeap<Reverse<(Instant, u64, u64)>>,
    // timer id -> (generation of its pending deadline, callback); absent when stopped or fired.
    pending: FxHashMap<u64, (u64, Callback)>,
    next_id: u64,
    next_generation: u64,
}

struct TimerThread {
    st: Mutex<TimerState>,
    wake: Condvar,
}

impl TimerState {
    // Takes the callback of the earliest timer whose deadline `now` has reached. The heap also holds entries of timers
    // that were stopped or re-armed since; they are dropped.
    fn take_expired(&mut self, now: Instant) -> Option<Callback> {
        while let Some(&Reverse((deadline, id, generation))) = self.heap.peek()
            && deadline <= now
        {
            self.heap.pop();
            if self.pending.get(&id).is_some_and(|(g, _)| *g == generation) {
                return self.pending.remove(&id).map(|(_, f)| f);
            }
        }
        None
    }
}

/// Runs the callbacks of the timers whose deadline has passed, on this thread.
pub fn run_expired_timers() {
    let t = timer_thread();
    loop {
        // The lock is released before the callback, which may re-arm its timer.
        let expired = t.st.lock().unwrap().take_expired(Instant::now());
        let Some(f) = expired else { return };
        f();
    }
}

#[expect(
    clippy::infinite_loop,
    reason = "the process-wide timer thread waits for deadlines until process exit"
)]
fn timer_thread() -> &'static TimerThread {
    static TIMERS: OnceLock<&'static TimerThread> = OnceLock::new();
    TIMERS.get_or_init(|| {
        let t: &'static TimerThread = Box::leak(Box::new(TimerThread {
            st: Mutex::new(TimerState {
                heap: BinaryHeap::new(),
                pending: FxHashMap::default(),
                next_id: 0,
                next_generation: 0,
            }),
            wake: Condvar::new(),
        }));
        if tsrs_core::NO_THREADS {
            return t;
        }
        std::thread::Builder::new()
            .name("project-timers".to_string())
            .spawn(move || {
                let mut st = t.st.lock().unwrap();
                loop {
                    let now = Instant::now();
                    if let Some(f) = st.take_expired(now) {
                        go(move || f());
                        continue;
                    }
                    let deadline = st.heap.peek().map(|Reverse((deadline, ..))| *deadline);
                    st = match deadline {
                        None => t.wake.wait(st).unwrap(),
                        Some(deadline) => t.wake.wait_timeout(st, deadline - now).unwrap().0,
                    };
                }
            })
            .expect("failed to spawn timer thread");
        t
    })
}

// Go `*time.Timer` created by `time.AfterFunc`.
pub struct Timer {
    id: u64,
    f: Callback,
}

// Go `time.AfterFunc(d, f)`.
pub fn after_func(d: Duration, f: impl Fn() + Send + Sync + 'static) -> Timer {
    let t = timer_thread();
    let f: Callback = Arc::new(f);
    let mut st = t.st.lock().unwrap();
    st.next_id += 1;
    let id = st.next_id;
    schedule(&mut st, id, d, Arc::clone(&f));
    drop(st);
    t.wake.notify_one();
    Timer { id, f }
}

fn schedule(st: &mut TimerState, id: u64, d: Duration, f: Callback) {
    st.next_generation += 1;
    let generation = st.next_generation;
    st.pending.insert(id, (generation, f));
    st.heap.push(Reverse((Instant::now() + d, id, generation)));
}

impl Timer {
    // Go `t.Stop()`: reports whether the call stopped the timer (false if it already fired or was stopped).
    pub fn stop(&self) -> bool {
        let t = timer_thread();
        t.st.lock().unwrap().pending.remove(&self.id).is_some()
    }

    // Go `t.Reset(d)`: re-arms the timer (also after it fired); reports whether it was pending.
    pub(crate) fn reset(&self, d: Duration) -> bool {
        let t = timer_thread();
        let mut st = t.st.lock().unwrap();
        let was_pending = st.pending.contains_key(&self.id);
        schedule(&mut st, self.id, d, Arc::clone(&self.f));
        drop(st);
        t.wake.notify_one();
        was_pending
    }
}
