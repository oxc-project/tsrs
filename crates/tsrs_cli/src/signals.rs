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
        use nix::sys::signal::{SigSet, SigmaskHow, Signal};

        let watched = [Signal::SIGINT, Signal::SIGTERM];
        let mut set = SigSet::empty();
        for signal in watched {
            set.add(signal);
        }
        let old = set.thread_swap_mask(SigmaskHow::SIG_BLOCK).expect("failed to block interrupts");
        for signal in watched {
            // Go's Notify also catches signals ignored by the launching shell.
            // An ignored signal would be discarded before sigwait could see it.
            // SAFETY: startup runs before other threads. Both signals are
            // blocked and SIG_DFL installs no callback.
            let previous = unsafe { libc::signal(signal as i32, libc::SIG_DFL) };
            assert_ne!(previous, libc::SIG_ERR, "failed to reset {signal}");
            if signal == Signal::SIGINT && previous == libc::SIG_IGN {
                // Relaxed is enough. Startup writes this once before spawning any readers.
                SIGINT_IGNORED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if !old.contains(signal) {
                tsrs_core::sigmask::blocked_by_process(&[signal as i32]);
            }
        }
        std::thread::Builder::new()
            .name("signals".to_string())
            .spawn(move || {
                loop {
                    let Ok(signal) = set.wait() else { continue };
                    let signal = signal as i32;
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
extern "system" fn console_ctrl_handler(ctrl_type: u32) -> windows_sys::core::BOOL {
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
pub fn exit_with_signal(sig: i32) -> ! {
    // A shell that ignored SIGINT expects an ordinary exit with status
    // 128 + SIGINT. Otherwise restore the default and raise it on this
    // thread, so the sigwait thread cannot consume it a second time.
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
