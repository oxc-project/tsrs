// cmd/tsc/main.go runWithSignals, platform.go notifySignals and osutil/signal_unix.go / signal_other.go
// ExitWithSignal: every command runs under a context that the first SIGINT or SIGTERM cancels; the process then waits
// for the command's cleanup and ends with that signal. A second signal ends it at once.
//
// On Unix, signal-hook wakes a listener through a pipe. Only the listener needs to unblock signals inherited
// blocked from the shell. The command and its children keep the startup signal mask.
// On Windows a console control handler receives events as in Go. Ctrl+C and Ctrl+Break are SIGINT.
// Closing the console, logging off and shutting down are SIGTERM. The process exits with status 1 after cleanup
// (osutil signal_other.go).

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

use tsrs_core::context::Context;

struct State {
    // Signals the main thread has not handled yet, in arrival order (Go's buffered channel).
    signals: VecDeque<i32>,
    // The command's exit status, once it returned.
    done: Option<i32>,
    // Go's `stopSignals`: a signal after it takes its default action.
    stopped: bool,
}

static STATE: Mutex<State> =
    Mutex::new(State { signals: VecDeque::new(), done: None, stopped: false });
static CHANGED: Condvar = Condvar::new();

// Whether SIGINT was ignored when the process started (signal.Reset restores that for SIGINT).
#[cfg(unix)]
static SIGINT_IGNORED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn lock() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Go `notifySignals(signals, syscall.SIGINT, syscall.SIGTERM)`: starts catching SIGINT and SIGTERM.
///
/// Install the handlers before starting the command. An exec resets caught signals to their default actions.
pub fn notify_interrupts() {
    #[cfg(unix)]
    {
        use nix::sys::signal::{SigSet, Signal};
        use signal_hook::iterator::Signals;

        // Go restores SIGINT's inherited disposition after cleanup. Read it before
        // installing the listener, even when the shell ignored the signal.
        // Relaxed suffices because this is initialized before starting any readers.
        SIGINT_IGNORED
            .store(crumbkit_signal::is_ignored(libc::SIGINT), std::sync::atomic::Ordering::Relaxed);
        let mut interrupts =
            Signals::new([libc::SIGINT, libc::SIGTERM]).expect("failed to register interrupts");
        std::thread::Builder::new()
            .name("signals".to_string())
            .spawn(move || {
                let mut watched = SigSet::empty();
                watched.add(Signal::SIGINT);
                watched.add(Signal::SIGTERM);
                watched.thread_unblock().expect("failed to unblock interrupts");
                for signal in interrupts.forever() {
                    if received(signal) {
                        continue;
                    }
                    // After signal.Stop, restore the startup behavior for SIGINT.
                    if signal != libc::SIGINT
                        || !SIGINT_IGNORED.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        exit_with_signal(signal);
                    }
                }
            })
            .expect("failed to spawn the signal thread");
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};

        // Register synchronously, before the command starts. A process without
        // a console cannot receive console control events.
        let (Ok(mut interrupt), Ok(mut brk), Ok(mut close), Ok(mut logoff), Ok(mut shutdown)) =
            (ctrl_c(), ctrl_break(), ctrl_close(), ctrl_logoff(), ctrl_shutdown())
        else {
            return;
        };
        std::thread::Builder::new()
            .name("signals".to_string())
            .spawn(move || {
                // Tokio parks the native handler for close, logoff and shutdown
                // so Windows lets the command run its cleanup before exit.
                let runtime =
                    tokio::runtime::Builder::new_current_thread().build().expect("signal runtime");
                runtime.block_on(async {
                    loop {
                        let signal = tokio::select! {
                            Some(()) = interrupt.recv() => libc::SIGINT,
                            Some(()) = brk.recv() => libc::SIGINT,
                            Some(()) = close.recv() => libc::SIGTERM,
                            Some(()) = logoff.recv() => libc::SIGTERM,
                            Some(()) = shutdown.recv() => libc::SIGTERM,
                            else => return,
                        };
                        if !received(signal) {
                            return;
                        }
                    }
                });
            })
            .expect("failed to spawn the signal thread");
    }
}

/// Go's `sigsend`: hands the signal to the main thread, unless the command already finished (`signal.Stop`).
fn received(signal: i32) -> bool {
    let mut state = lock();
    if state.stopped {
        return false;
    }
    state.signals.push_back(signal);
    CHANGED.notify_all();
    true
}

/// Go `runWithSignals`: runs `run` under a context that the first signal cancels, and waits for it.
///
/// `run` gets its own thread, with a stack of `stack_size` bytes. A second signal terminates without waiting. After a
/// signal, the process ends with it once `run` returns, so this returns only the status of a run that no signal
/// interrupted. `panic_status` is the status of a run that panicked.
pub fn run_with_signals(
    stack_size: usize,
    panic_status: i32,
    run: impl FnOnce(&Context) -> i32 + Send + 'static,
) -> i32 {
    let (ctx, cancel) = Context::background().with_cancel();
    std::thread::Builder::new()
        .name("tsrs".to_string())
        .stack_size(stack_size)
        .spawn(move || {
            let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&ctx)))
                .unwrap_or(panic_status);
            lock().done = Some(status);
            CHANGED.notify_all();
        })
        .expect("failed to spawn the command thread");

    let mut interrupted: Option<i32> = None;
    let mut state = lock();
    loop {
        if let Some(sig) = state.signals.pop_front() {
            if interrupted.is_some() {
                drop(state);
                exit_with_signal(sig);
            }
            interrupted = Some(sig);
            cancel.call();
            continue;
        }
        if let Some(status) = state.done {
            cancel.call();
            state.stopped = true;
            if interrupted.is_none() {
                // Account for a signal queued as the command finished.
                match state.signals.pop_front() {
                    Some(sig) => interrupted = Some(sig),
                    None => return status,
                }
            }
            drop(state);
            exit_with_signal(interrupted.unwrap());
        }
        state = CHANGED.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

/// Go `osutil.ExitWithSignal` (`signal_unix.go`): terminates with `sig`, falling back to an exit code if the signal is
/// ignored or cannot terminate the process.
#[cfg(unix)]
pub fn exit_with_signal(sig: i32) -> ! {
    // A shell that ignored SIGINT expects an ordinary exit with status
    // 128 + SIGINT. Otherwise restore the default and raise it on this
    // thread, so the listener cannot consume it a second time.
    let ignored = sig == libc::SIGINT && SIGINT_IGNORED.load(std::sync::atomic::Ordering::Relaxed);
    if !ignored && let Err(err) = signal_hook::low_level::emulate_default_handler(sig) {
        eprintln!("Cannot re-raise signal {}: {err}", signal_name(sig));
    }
    std::process::exit(128 + sig)
}

// Go's `syscall.Signal.String()` for the two signals caught here.
#[cfg(unix)]
fn signal_name(sig: i32) -> String {
    match sig {
        libc::SIGINT => "interrupt".to_string(),
        libc::SIGTERM => "terminated".to_string(),
        _ => format!("signal {sig}"),
    }
}

/// Go `osutil.ExitWithSignal` (`signal_other.go`): terminates unsuccessfully on platforms without Unix signals.
#[cfg(not(unix))]
pub fn exit_with_signal(_sig: i32) -> ! {
    std::process::exit(1)
}
