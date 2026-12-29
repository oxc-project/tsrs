//! Tasks and callback IDs for a server borrowing its compiler graph.
#![forbid(unsafe_code)]

use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};

type Task<'db> = Box<dyn FnOnce() + Send + 'db>;
type Callback<'db> = Arc<dyn Fn() + Send + Sync + 'db>;

struct State<'db> {
    pending: Mutex<FxHashMap<u64, Task<'db>>>,
    services: Mutex<FxHashMap<u64, Service<'db>>>,
    jobs: mpsc::Sender<Option<Task<'db>>>,
    notices: mpsc::Sender<Notice>,
    next: AtomicU64,
    callbacks: Mutex<FxHashMap<u64, Callback<'db>>>,
}

#[derive(Clone, Default)]
pub struct Workers<'db>(
    Arc<std::sync::OnceLock<Weak<State<'db>>>>,
    Arc<std::sync::OnceLock<Weak<Callbacks<'db>>>>,
);

/// An owned graph has no background thread. Its timer and cancellation
/// callbacks re-enter it through a weak owner, carrying only the callback ID.
pub struct Callbacks<'db> {
    next: AtomicU64,
    handlers: Mutex<FxHashMap<u64, Callback<'db>>>,
    deliver: Delivery,
}

type Delivery = Arc<dyn Fn(CallbackEvent) + Send + Sync>;
pub struct CallbackEvent {
    id: u64,
    invoke: bool,
    remove: bool,
}

impl<'db> Callbacks<'db> {
    pub fn new(deliver: impl Fn(CallbackEvent) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            next: AtomicU64::new(0),
            handlers: Mutex::default(),
            deliver: Arc::new(deliver),
        })
    }

    pub fn bind(self: &Arc<Self>, workers: &Workers<'db>) {
        assert!(workers.1.set(Arc::downgrade(self)).is_ok());
    }

    pub fn dispatch(&self, event: &CallbackEvent) {
        let handler = {
            let mut handlers = self.handlers.lock().unwrap();
            if event.remove { handlers.remove(&event.id) } else { handlers.get(&event.id).cloned() }
        };
        if event.invoke
            && let Some(handler) = handler
        {
            handler();
        }
    }
}

type Packet = Box<dyn std::any::Any + Send>;
type Service<'db> = Arc<dyn Fn(Packet) + Send + Sync + 'db>;

/// Only owned messages cross the lifetime boundary. The callback and all
/// borrowed graph data stay inside the worker scope, including during unwinding.
pub struct Endpoint<Q, R> {
    tx: mpsc::Sender<Notice>,
    id: u64,
    types: std::marker::PhantomData<fn(Q) -> R>,
}

impl<Q: Send + 'static, R: Send + 'static> Endpoint<Q, R> {
    pub fn call(&self, request: Q) -> Result<R, mpsc::RecvError> {
        let (tx, rx) = mpsc::channel::<R>();
        self.tx
            .send(Notice::Call(self.id, Box::new((request, tx))))
            .map_err(|_| mpsc::RecvError)?;
        rx.recv()
    }
}
impl<Q, R> Drop for Endpoint<Q, R> {
    fn drop(&mut self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Notice::Detach(self.id, tx)).is_ok() && !DISPATCHING.get() {
            let _ = rx.recv();
        }
    }
}

enum Notice {
    Launch(u64, String, mpsc::Sender<std::io::Result<()>>),
    Call(u64, Packet),
    Detach(u64, mpsc::Sender<()>),
    Invoke(u64),
    Release(u64, mpsc::Sender<()>),
    Forget(u64),
    End,
}

thread_local! {static DISPATCHING:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}

/// A context or timer can keep this signal after the session has stopped.
/// Only an ID crosses the channel. The compiler references stay in the scope.
enum Destination {
    Queue(mpsc::Sender<Notice>),
    Owner(Delivery),
}

pub struct Trigger {
    destination: Destination,
    id: u64,
}

impl Trigger {
    pub(crate) fn is_queued(&self) -> bool {
        matches!(&self.destination, Destination::Queue(_))
    }

    pub fn notify(&self) {
        match &self.destination {
            Destination::Queue(tx) => {
                let _ = tx.send(Notice::Invoke(self.id));
            }
            Destination::Owner(deliver) => {
                deliver(CallbackEvent { id: self.id, invoke: true, remove: false });
            }
        }
    }

    /// Release a checkout before the caller continues. A nested destructor
    /// running on the dispatcher queues its release without waiting on itself.
    pub fn release(self) {
        match &self.destination {
            Destination::Queue(notices) => {
                let (tx, rx) = mpsc::channel();
                if notices.send(Notice::Release(self.id, tx)).is_ok() && !DISPATCHING.get() {
                    let _ = rx.recv();
                }
            }
            Destination::Owner(deliver) => {
                deliver(CallbackEvent { id: self.id, invoke: true, remove: true });
            }
        }
    }
}

impl Drop for Trigger {
    fn drop(&mut self) {
        match &self.destination {
            Destination::Queue(tx) => {
                let _ = tx.send(Notice::Forget(self.id));
            }
            Destination::Owner(deliver) => {
                deliver(CallbackEvent { id: self.id, invoke: false, remove: true });
            }
        }
    }
}

struct Shutdown<'a, 'db> {
    state: &'a State<'db>,
    count: usize,
}

impl Drop for Shutdown<'_, '_> {
    fn drop(&mut self) {
        let _ = self.state.notices.send(Notice::End);
        for _ in 0..self.count {
            let _ = self.state.jobs.send(None);
        }
    }
}

impl<'db> Workers<'db> {
    pub fn run<R>(count: usize, stack_size: usize, f: impl FnOnce(Self) -> R) -> R {
        let workers = Self::default();
        workers.serve(count, stack_size, || f(workers.clone()))
    }

    /// Run this owner's workers once. A replacement graph can check its
    /// inputs before starting any threads or publishing callbacks.
    pub fn serve<R>(&self, count: usize, stack_size: usize, f: impl FnOnce() -> R) -> R {
        assert_ne!(count, 0);
        let (jobs, rx) = mpsc::channel();
        let (notices, notifications) = mpsc::channel();
        let state = Arc::new(State {
            pending: Mutex::default(),
            services: Mutex::default(),
            jobs,
            notices,
            next: AtomicU64::new(0),
            callbacks: Mutex::default(),
        });
        assert!(self.0.set(Arc::downgrade(&state)).is_ok());
        let rx = Mutex::new(rx);
        std::thread::scope(|scope| {
            let mut guard = Shutdown { state: &state, count: 0 };
            for id in 0..count {
                std::thread::Builder::new()
                    .name(format!("tsrs-session-{id}"))
                    .stack_size(stack_size)
                    .spawn_scoped(scope, || {
                        loop {
                            let next = rx.lock().unwrap().recv();
                            let Ok(Some(task)) = next else { break };
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
                        }
                    })
                    .expect("start session worker");
                guard.count += 1;
            }
            let dispatcher = &*state;
            std::thread::Builder::new()
                .name("tsrs-session-events".to_string())
                .stack_size(stack_size)
                .spawn_scoped(scope, move || dispatcher.dispatch(notifications, stack_size))
                .expect("start dispatcher");
            f()
        })
    }

    pub fn enqueue(&self, f: impl FnOnce() + Send + 'db) {
        if let Some(state) = self.0.get().and_then(Weak::upgrade) {
            let _ = state.jobs.send(Some(Box::new(f)));
        }
    }

    pub fn spawn(&self, name: &str, task: impl FnOnce() + Send + 'db) -> std::io::Result<()> {
        let gone = || std::io::Error::new(std::io::ErrorKind::BrokenPipe, "server workers stopped");
        let state = self.0.get().and_then(Weak::upgrade).ok_or_else(gone)?;
        let (tx, rx) = mpsc::channel();
        // Relaxed: the counter only issues keys. The map lock publishes the job.
        let id = state.next.fetch_add(1, Ordering::Relaxed);
        state.pending.lock().unwrap().insert(id, Box::new(task));
        if state.notices.send(Notice::Launch(id, name.to_string(), tx)).is_err() {
            let unused = state.pending.lock().unwrap().remove(&id);
            drop(unused);
            return Err(gone());
        }
        rx.recv().unwrap_or_else(|_| Err(gone()))
    }

    pub fn service<Q: Send + 'static, R: Send + 'static>(
        &self,
        f: impl Fn(Q) -> R + Send + Sync + 'db,
    ) -> Endpoint<Q, R> {
        let state = self.0.get().and_then(Weak::upgrade).expect("service outside session scope");
        // Relaxed: the counter only issues keys. The map lock publishes the job.
        let id = state.next.fetch_add(1, Ordering::Relaxed);
        let old = state.services.lock().unwrap().insert(
            id,
            Arc::new(move |p| {
                let (arg, tx) =
                    *p.downcast::<(Q, mpsc::Sender<R>)>().expect("typed service message");
                let _ = tx.send(f(arg));
            }),
        );
        assert!(old.is_none());
        Endpoint { tx: state.notices.clone(), id, types: std::marker::PhantomData }
    }

    pub fn register(&self, f: impl Fn() + Send + Sync + 'db) -> Trigger {
        if let Some(local) = self.1.get().and_then(Weak::upgrade) {
            // Relaxed: the counter only issues keys. The map lock publishes the job.
            let id = local.next.fetch_add(1, Ordering::Relaxed);
            let old = local.handlers.lock().unwrap().insert(id, Arc::new(f));
            assert!(old.is_none());
            return Trigger { destination: Destination::Owner(Arc::clone(&local.deliver)), id };
        }
        let state = self.0.get().and_then(Weak::upgrade).expect("callback outside session scope");
        // Relaxed: the counter only issues keys. The map lock publishes the job.
        let id = state.next.fetch_add(1, Ordering::Relaxed);
        let old = state.callbacks.lock().unwrap().insert(id, Arc::new(f));
        assert!(old.is_none());
        Trigger { destination: Destination::Queue(state.notices.clone()), id }
    }
}

impl State<'_> {
    fn dispatch(&self, notifications: mpsc::Receiver<Notice>, stack_size: usize) {
        DISPATCHING.set(true);
        std::thread::scope(|scope| {
            for notice in notifications {
                match notice {
                    Notice::Invoke(id) => {
                        let cb = self.callbacks.lock().unwrap().get(&id).cloned();
                        if let Some(cb) = cb {
                            let _ = self.jobs.send(Some(Box::new(move || cb())));
                        }
                    }
                    Notice::Release(id, done) => {
                        let cb = self.callbacks.lock().unwrap().remove(&id);
                        if let Some(cb) = cb {
                            cb();
                        }
                        let _ = done.send(());
                    }
                    Notice::Forget(id) => {
                        let old = self.callbacks.lock().unwrap().remove(&id);
                        drop(old);
                    }

                    Notice::Launch(id, name, started) => {
                        let task = self.pending.lock().unwrap().remove(&id).expect("scoped task");
                        let result = std::thread::Builder::new()
                            .name(name)
                            .stack_size(stack_size)
                            .spawn_scoped(scope, task)
                            .map(drop);
                        let _ = started.send(result);
                    }
                    Notice::Call(id, p) => {
                        let service = self.services.lock().unwrap().get(&id).cloned();
                        if let Some(service) = service {
                            // A request can make a synchronous callback that itself re-enters
                            // the server. It cannot wait for a fixed pool of blocked callers.
                            let _ = std::thread::Builder::new()
                                .name("tsrs-session-request".into())
                                .stack_size(stack_size)
                                .spawn_scoped(scope, move || {
                                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                        || service(p),
                                    ));
                                });
                        }
                    }
                    Notice::Detach(id, tx) => {
                        let entry = self.services.lock().unwrap().remove(&id);
                        drop(entry);
                        let _ = tx.send(());
                    }
                    Notice::End => break,
                }
            }
        });
    }
}
