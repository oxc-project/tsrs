use std::time::Duration;

use tsrs_core::context::*;

#[test]
fn cancel_propagates_to_children_and_runs_after_funcs() {
    let bg = Context::background();
    assert!(bg.done_is_nil());
    let ctx = with_request_id(&with_checker_lifetime(&bg, CheckerLifetime::Diagnostics), "42");
    let (parent, cancel) = ctx.with_cancel();
    let (child, _child_cancel) = with_request_id(&parent, "43").with_cancel();
    assert_eq!(get_request_id(&child), "43");
    assert_eq!(get_request_id(&parent), "42");
    assert_eq!(get_checker_lifetime(&child), CheckerLifetime::Diagnostics);
    assert!(!child.done_is_nil());
    let (tx, rx) = std::sync::mpsc::channel();
    child.after_func(move || tx.send(()).unwrap());
    assert!(child.err().is_none());
    cancel.call();
    assert_eq!(parent.err(), Some(ContextError::Canceled));
    assert_eq!(child.err(), Some(ContextError::Canceled));
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let (late, _) = parent.with_cancel();
    assert!(late.is_canceled());
    assert!(!with_request_id(&bg, "x").is_canceled());
}

#[test]
fn timeout_expires() {
    let (ctx, _cancel) = Context::background().with_timeout(Duration::from_millis(10));
    assert!(ctx.wait_timeout(Duration::from_secs(5)));
    assert_eq!(ctx.err(), Some(ContextError::DeadlineExceeded));
}

#[test]
fn cancellation_dispatches_cleanup_on_the_borrowed_worker() {
    let name = String::from("cleanup");
    let (tx, rx) = std::sync::mpsc::channel();
    tsrs_core::scoped::Workers::run(1, 2 << 20, |workers| {
        let (ctx, cancel) = Context::background().with_cancel();
        let stopped = ctx.notify_on_cancel(workers.register(|| tx.send("stopped").unwrap()));
        assert!(stopped.stop());
        let sent = ctx.notify_on_cancel(workers.register(|| tx.send(name.as_str()).unwrap()));
        cancel.call();
        assert!(!sent.stop());
        ctx.notify_on_cancel(workers.register(|| tx.send("late").unwrap()));
        cancel.call();
        for expected in ["cleanup", "late"] {
            assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), expected);
        }
    });
    assert!(rx.try_recv().is_err());
}

#[test]
fn an_owned_callback_stays_off_the_cancelling_thread() {
    use tsrs_core::scoped::{Callbacks, Workers};
    let (tx, rx) = std::sync::mpsc::channel();
    let count = std::sync::atomic::AtomicUsize::new(0);
    let callbacks = Callbacks::new(move |event| {
        tx.send((std::thread::current().id(), event)).unwrap();
    });
    let workers = Workers::default();
    callbacks.bind(&workers);
    let (ctx, cancel) = Context::background().with_cancel();
    cancel.call();
    ctx.notify_on_cancel(workers.register(|| {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    // Delivery of the invocation and then removal of its registration
    // both happen outside the cancelling thread.
    for _ in 0..2 {
        let (thread, event) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_ne!(thread, std::thread::current().id());
        callbacks.dispatch(&event);
    }
    assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
}
