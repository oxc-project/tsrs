// cmd/tsc/main.go runWithSignals, platform.go notifySignals and osutil/signal_unix.go / signal_other.go
// ExitWithSignal: every command runs under a context that the first SIGINT or SIGTERM cancels; the process then waits
// for the command's cleanup and ends with that signal. A second signal ends it at once.
//
// The signals are blocked in every thread and taken by one thread with sigwait, so the main thread handles them as
// ordinary code rather than in a signal handler. On Windows a console control handler takes them, as Go's runtime
// does: Ctrl+C and Ctrl+Break are SIGINT; closing the console, logging off and shutting down are SIGTERM. The process
// then exits with status 1 after the command's cleanup (osutil signal_other.go).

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
/// Call it before the process starts any other thread: threads inherit the signal mask, and a thread that does not
/// block the signals would take them with their default action. Child processes inherit it too; the spawns restore
/// the mask the process started with (`tsrs_core::sigmask`), as Go's do.
#[cfg_attr(
    any(unix, windows),
    expect(unsafe_code, reason = "registers OS signal and console handlers")
)]
pub fn notify_interrupts() {
    #[cfg(unix)]
    {
        // SAFETY: sigaction with a null new action only reads the disposition; signal only changes the disposition
        // of these two signals; sigset_t is a plain bit set that sigemptyset initializes; pthread_sigmask only
        // changes this thread's signal mask and reports the old one; sigismember only reads a set.
        let set = unsafe {
            for sig in [libc::SIGINT, libc::SIGTERM] {
                let mut old: libc::sigaction = std::mem::zeroed();
                libc::sigaction(sig, std::ptr::null(), &raw mut old);
                // Go's Notify catches a signal that was ignored at startup too: an ignored signal is discarded
                // before sigwait could see it.
                if old.sa_sigaction == libc::SIG_IGN {
                    if sig == libc::SIGINT {
                        SIGINT_IGNORED.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    libc::signal(sig, libc::SIG_DFL);
                }
            }
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&raw mut set);
            libc::sigaddset(&raw mut set, libc::SIGINT);
            libc::sigaddset(&raw mut set, libc::SIGTERM);
            let mut old: libc::sigset_t = std::mem::zeroed();
            libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, &raw mut old);
            let newly_blocked: Vec<i32> = [libc::SIGINT, libc::SIGTERM]
                .into_iter()
                .filter(|&sig| libc::sigismember(&raw const old, sig) == 0)
                .collect();
            tsrs_core::sigmask::blocked_by_process(&newly_blocked);
            set
        };
        std::thread::Builder::new()
            .name("signals".to_string())
            .spawn(move || {
                loop {
                    let mut signal = 0;
                    // SAFETY: `set` and `signal` are valid for the call.
                    if unsafe { libc::sigwait(&raw const set, &raw mut signal) } == 0
                        && !received(signal)
                        // After signal.Stop the signal takes its default action (or none, if it was ignored at
                        // startup).
                        && !(signal == libc::SIGINT
                            && SIGINT_IGNORED.load(std::sync::atomic::Ordering::Relaxed))
                    {
                        exit_with_signal(signal);
                    }
                }
            })
            .expect("failed to spawn the signal thread");
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

        // SAFETY: `console_ctrl_handler` has the signature Windows calls and stays valid for the process.
        unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), 1) };
    }
}

/// Go runtime `ctrlHandler` (`os_windows.go`): runs on a thread Windows starts for the console event.
#[cfg(windows)]
#[expect(
    clippy::infinite_loop,
    reason = "Windows ends the process once the handler returns from a close, logoff or shutdown event"
)]
#[expect(unsafe_code, reason = "implements the Windows console callback ABI")]
unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> windows_sys::core::BOOL {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    };

    let signal = match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => libc::SIGINT,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => libc::SIGTERM,
        _ => return 0,
    };
    // Once the command finished (Go's signal.Stop) the next handler, the default one, ends the process.
    if !received(signal) {
        return 0;
    }
    if signal == libc::SIGTERM {
        // Windows ends the process when this returns; wait for the command's cleanup to end it instead.
        loop {
            std::thread::park();
        }
    }
    1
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
#[expect(unsafe_code, reason = "restores and raises a POSIX signal")]
pub fn exit_with_signal(sig: i32) -> ! {
    // signal.Reset: SIGINT gets back the disposition the process started with, SIGTERM its default (Go keeps its own
    // handler for SIGTERM, which then dies from the signal).
    let ignored = sig == libc::SIGINT && SIGINT_IGNORED.load(std::sync::atomic::Ordering::Relaxed);
    // SAFETY: signal, sigemptyset, sigaddset, pthread_sigmask and raise take a signal number and local values only.
    unsafe {
        libc::signal(sig, if ignored { libc::SIG_IGN } else { libc::SIG_DFL });
        if !ignored {
            // Unblocked in this thread and sent to it alone, so the signal thread's sigwait cannot take it.
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&raw mut set);
            libc::sigaddset(&raw mut set, sig);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const set, std::ptr::null_mut());
            if libc::raise(sig) != 0 {
                eprintln!(
                    "Cannot re-raise signal {}: {}",
                    signal_name(sig),
                    std::io::Error::last_os_error()
                );
            } else {
                // Signal delivery is asynchronous, but must not leave shutdown stuck.
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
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
