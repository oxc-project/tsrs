// Go `time.AfterFunc` / `(*time.Timer).Reset` / `Stop` (no Go file: docs/LSP.md "Threading model" maps Go's
// timers to one timer thread with an ordered set of deadlines). Callbacks run on the background workers (Go: each in its own
// goroutine), so a slow callback does not delay other timers.

use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;

use super::queue::go;

type Callback = Arc<dyn Fn() + Send + Sync>;

struct TimerState {
    // Exactly one deadline per armed timer. Frequent editor requests
    // stop and rearm the same timers before their old deadlines pass.
    deadlines: BTreeSet<(Instant, u64)>,
    pending: FxHashMap<u64, (Instant, Callback)>,
    next_id: u64,
}

struct TimerThread {
    st: Mutex<TimerState>,
    wake: Condvar,
}

#[expect(
    clippy::infinite_loop,
    reason = "the process-wide timer thread waits for deadlines until process exit"
)]
fn timer_thread() -> &'static TimerThread {
    static TIMERS: OnceLock<TimerThread> = OnceLock::new();
    static START: OnceLock<()> = OnceLock::new();
    let t = TIMERS.get_or_init(|| TimerThread {
        st: Mutex::new(TimerState {
            deadlines: BTreeSet::new(),
            pending: FxHashMap::default(),
            next_id: 0,
        }),
        wake: Condvar::new(),
    });
    START.get_or_init(|| {
        std::thread::Builder::new()
            .name("project-timers".to_string())
            .spawn(move || {
                let mut st = t.st.lock().unwrap();
                loop {
                    let now = Instant::now();
                    match st.deadlines.first().copied() {
                        None => st = t.wake.wait(st).unwrap(),
                        Some((deadline, id)) => {
                            if deadline > now {
                                st = t.wake.wait_timeout(st, deadline - now).unwrap().0;
                                continue;
                            }
                            st.deadlines.pop_first();
                            let (_, f) = st.pending.remove(&id).expect("deadline without a timer");
                            drop(st);
                            go(move || f());
                            st = t.st.lock().unwrap();
                        }
                    }
                }
            })
            .expect("failed to spawn timer thread");
    });
    t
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

fn schedule(st: &mut TimerState, id: u64, d: Duration, f: Callback) -> bool {
    let deadline = Instant::now() + d;
    let prev = st.pending.insert(id, (deadline, f));
    if let Some((old, _)) = &prev {
        st.deadlines.remove(&(*old, id));
    }
    st.deadlines.insert((deadline, id));
    prev.is_some()
}

impl Timer {
    // Go `t.Stop()`: reports whether the call stopped the timer (false if it already fired or was stopped).
    pub fn stop(&self) -> bool {
        let t = timer_thread();
        let mut st = t.st.lock().unwrap();
        let Some((deadline, _)) = st.pending.remove(&self.id) else { return false };
        st.deadlines.remove(&(deadline, self.id));
        true
    }

    // Go `t.Reset(d)`: re-arms the timer (also after it fired); reports whether it was pending.
    pub fn reset(&self, d: Duration) -> bool {
        let t = timer_thread();
        let mut st = t.st.lock().unwrap();
        let was_pending = schedule(&mut st, self.id, d, Arc::clone(&self.f));
        drop(st);
        t.wake.notify_one();
        was_pending
    }
}

pub fn after_scoped<'db>(
    workers: &tsrs_core::scoped::Workers<'db>,
    delay: Duration,
    f: impl Fn() + Send + Sync + 'db,
) -> Timer {
    let trigger = workers.register(f);
    after_func(delay, move || trigger.notify())
}
