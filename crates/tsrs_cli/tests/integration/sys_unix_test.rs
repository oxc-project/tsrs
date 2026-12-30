// cmd/tsc/sys_unix_test.go TestCommandLineTermination and TestTerminationCleanup.
// Every command runs under a context the first SIGINT or SIGTERM cancels; the process then waits for the command's
// cleanup and ends with that signal (or with status 128 + signal when SIGINT was ignored at startup). A second
// signal ends it at once.
//
// As in Go, a compilation that is active when the signal comes, and the cleanup cases, run in a helper process: this
// test binary run again with only `signals_helper` selected (Go's TestMain helpers). Its file system blocks the read
// of `index.ts` until the context is cancelled, so the compilation sees the cancellation once the read returns. The
// other cases run the `tsrs` binary. Every child starts with SIGINT and SIGTERM at their default action (SIGINT
// ignored where a case asks for it): a shell that runs the tests in the background ignores SIGINT, and its children
// inherit that. The profiling variants are not ported (pprof is not; docs/PORTING.md).

#![cfg(unix)]

use nix::sys::signal::{SigSet, Signal, kill};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use tsrs_cli::signals;
use tsrs_core::context::Context;
use tsrs_execute::execute;
use tsrs_execute::sys::{OsSys, new_system};
use tsrs_execute::tsc::{ReadWriteCloser, System};
use tsrs_vfs::{Entries, FS, FileInfo};

// The helper's mode: `active` (a command line, with the blocking file system) or `termination:<case>`.
const HELPER_MODE: &str = "TSRS_SIGNALS_HELPER";
// The command line of an `active` helper, separated by spaces.
const HELPER_ARGS: &str = "TSRS_SIGNALS_HELPER_ARGS";
const LAUNCH: &str = "TSRS_SIGNALS_LAUNCH";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Watch,
    Lsp,
    ApiAsync,
    ApiSync,
    ApiWaitingForConnection,
    // A compilation blocked reading `index.ts` when the signal comes.
    Active,
}

// Go's TestMain: outside a helper process this test does nothing.
#[test]
fn signals_helper() {
    let Ok(mode) = std::env::var(HELPER_MODE) else {
        return;
    };
    if let Ok(action) = std::env::var(LAUNCH) {
        launch(&mode, &std::env::var(HELPER_ARGS).unwrap(), action == "ignore");
    }
    let mask = SigSet::thread_get_mask().unwrap();
    signals::notify_interrupts();
    let current = SigSet::thread_get_mask().unwrap();
    for signal in [Signal::SIGINT, Signal::SIGTERM] {
        assert_eq!(mask.contains(signal), current.contains(signal));
    }
    if mode == "mapper" {
        check_mapper_mask();
        return;
    }
    let status = if mode == "active" {
        let args: Vec<String> =
            std::env::var(HELPER_ARGS).unwrap().split_whitespace().map(str::to_string).collect();
        signals::run_with_signals(512 << 20, 1, move |ctx| active_compilation(ctx, args))
    } else {
        let case = mode.strip_prefix("termination:").unwrap().to_string();
        signals::run_with_signals(1 << 20, 1, move |ctx| termination(ctx, &case))
    };
    std::process::exit(status);
}

// TSGO_ACTIVE_COMPILATION: the command line, as `tsrs` runs it, on a file system whose read of `index.ts` waits for
// the cancellation.
fn active_compilation(ctx: &Context, args: Vec<String>) -> i32 {
    tsrs_compiler::with_session(|db| {
        let os: OsSys = new_system();
        let fs: Arc<dyn FS> = Arc::new(CancellableFs { inner: os.fs(), ctx: ctx.clone() });
        let sys = Arc::new(HelperSys { os, fs });
        let result = execute::command_line_shared(db, ctx, Arc::<HelperSys>::clone(&sys), args);
        sys.flush();
        result.status as i32
    })
}

// TSGO_TERMINATION_HELPER: a command that waits for the cancellation, then for one byte of input before it returns.
fn termination(ctx: &Context, case: &str) -> i32 {
    if case == "normal" {
        return 42;
    }
    println!("ready");
    ctx.wait();
    println!("cancelled");
    std::io::stdin().read_exact(&mut [0]).unwrap();
    println!("cleanup complete");
    0
}

// Go's cancellableCompilerFS.
struct CancellableFs {
    inner: Arc<dyn FS>,
    ctx: Context,
}

impl FS for CancellableFs {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.inner.use_case_sensitive_file_names()
    }
    fn file_exists(&self, path: &str) -> bool {
        self.inner.file_exists(path)
    }
    fn read_file(&self, path: &str) -> Option<String> {
        if path.ends_with("/index.ts") {
            println!("compiler-loading");
            self.ctx.wait();
        }
        self.inner.read_file(path)
    }
    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.write_file(path, data)
    }
    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.append_file(path, data)
    }
    fn remove(&self, path: &str) -> Result<(), String> {
        self.inner.remove(path)
    }
    fn chtimes(&self, path: &str, a_time: SystemTime, m_time: SystemTime) -> Result<(), String> {
        self.inner.chtimes(path, a_time, m_time)
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.inner.directory_exists(path)
    }
    fn get_accessible_entries(&self, path: &str) -> Entries {
        self.inner.get_accessible_entries(path)
    }
    fn stat(&self, path: &str) -> Option<FileInfo> {
        self.inner.stat(path)
    }
    fn realpath(&self, path: &str) -> String {
        self.inner.realpath(path)
    }
}

// The process's system with the file system replaced.
struct HelperSys {
    os: OsSys,
    fs: Arc<dyn FS>,
}

impl System for HelperSys {
    fn fs(&self) -> Arc<dyn FS> {
        Arc::clone(&self.fs)
    }
    fn default_library_path(&self) -> &str {
        self.os.default_library_path()
    }
    fn get_current_directory(&self) -> &str {
        self.os.get_current_directory()
    }
    fn write(&self, text: &str) {
        self.os.write(text);
    }
    fn flush(&self) {
        self.os.flush();
    }
    fn write_output_is_tty(&self) -> bool {
        self.os.write_output_is_tty()
    }
    fn get_environment_variable(&self, name: &str) -> Option<String> {
        self.os.get_environment_variable(name)
    }
    fn spawn(
        &self,
        command: &[String],
        dir: &str,
        stderr: Option<Box<dyn std::io::Write + Send>>,
    ) -> Result<ReadWriteCloser, String> {
        self.os.spawn(command, dir, stderr)
    }
    fn now(&self) -> Instant {
        self.os.now()
    }
    fn since_start(&self) -> Duration {
        self.os.since_start()
    }
}

#[test]
fn command_line_termination() {
    let cases: &[(&str, &str, Kind, bool)] = &[
        ("watch", "--watch --project tsconfig.json", Kind::Watch, false),
        ("buildWatch", "--build --watch tsconfig.json", Kind::Watch, false),
        ("watchIgnoredInterrupt", "--watch --project tsconfig.json", Kind::Watch, true),
        ("lsp", "--lsp --stdio", Kind::Lsp, false),
        ("apiAsync", "--api --async", Kind::ApiAsync, false),
        ("apiSync", "--api", Kind::ApiSync, false),
        ("apiWaitingForConnection", "--api --pipe api.sock", Kind::ApiWaitingForConnection, false),
        ("compileActive", "--project tsconfig.json --extendedDiagnostics", Kind::Active, false),
        (
            "incrementalActive",
            "--project tsconfig.json --incremental --extendedDiagnostics",
            Kind::Active,
            false,
        ),
        ("buildActive", "--build tsconfig.json --extendedDiagnostics", Kind::Active, false),
        (
            "watchActive",
            "--watch --project tsconfig.json --extendedDiagnostics",
            Kind::Active,
            false,
        ),
        (
            "buildWatchActive",
            "--build --watch tsconfig.json --extendedDiagnostics",
            Kind::Active,
            false,
        ),
    ];
    std::thread::scope(|scope| {
        // Every case starts before the first is joined.
        #[expect(
            clippy::needless_collect,
            reason = "the cases run at once; a lazy iterator would run them in turn"
        )]
        let runs: Vec<_> = cases
            .iter()
            .flat_map(|&case| [libc::SIGINT, libc::SIGTERM].map(move |sig| (case, sig)))
            .map(|((name, args, kind, ignore_interrupt), sig)| {
                let run = scope.spawn(move || terminate(name, args, kind, ignore_interrupt, sig));
                (name, sig, run)
            })
            .collect();
        let failures: Vec<String> = runs
            .into_iter()
            .filter_map(|(name, sig, run)| {
                run.join()
                    .err()
                    .map(|panic| format!("{name}/{}: {}", signal_name(sig), message(&*panic)))
            })
            .collect();
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    });
}

fn terminate(name: &str, args: &str, kind: Kind, ignore_interrupt: bool, sig: i32) {
    let dir = TempDir::new(&format!("{name}-{}", signal_name(sig)));
    let project = dir.path();
    std::fs::write(project.join("index.ts"), "export const value = 1;\n").unwrap();
    // Exercise termination without loading and checking libraries in every subprocess.
    std::fs::write(
        project.join("tsconfig.json"),
        r#"{"compilerOptions":{"pretty":false,"noLib":true,"noCheck":true},"files":["index.ts"]}"#,
    )
    .unwrap();
    let output = project.join("output.txt");
    let command = helper(if kind == Kind::Active { "active" } else { "cli" }, args);
    let (mut child, mut stdin) = spawn(command, project, &output, ignore_interrupt);

    match kind {
        Kind::Active => wait_for_output(&mut child, &output, "compiler-loading"),
        Kind::ApiWaitingForConnection => {
            wait_for(&mut child, &output, || project.join("api.sock").join("socket").exists());
        }
        Kind::Lsp | Kind::ApiAsync | Kind::ApiSync => {
            let (request, expected) = match kind {
                Kind::Lsp => (
                    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#,
                    r#""capabilities""#,
                ),
                _ => (
                    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
                    r#""currentDirectory""#,
                ),
            };
            if kind == Kind::ApiSync {
                // MessagePack request tuple: [1, "initialize", "{}"].
                stdin.write_all(b"\x93\x01\xc4\x0ainitialize\xc4\x02{}").unwrap();
            } else {
                write!(stdin, "Content-Length: {}\r\n\r\n{request}", request.len()).unwrap();
            }
            stdin.flush().unwrap();
            wait_for_output(&mut child, &output, expected);
        }
        Kind::Watch => wait_for_output(&mut child, &output, "Watching for file changes."),
    }
    signal(&child, sig);
    let status = wait_for_exit(&mut child, &output);
    let text = read_output(&output);
    if kind == Kind::Active {
        assert!(
            !text.contains("Total time:"),
            "cancelled compilation reported completion:\n{text}"
        );
        assert!(!project.join("index.js").exists(), "the cancelled compilation emitted:\n{text}");
    }
    if kind == Kind::Lsp {
        // lsp.go: the server's run error, the cancelled context, is the last line on stderr.
        assert!(text.ends_with("context canceled\n"), "{text}");
    }
    if ignore_interrupt && sig == libc::SIGINT {
        assert_eq!(status.code(), Some(128 + sig), "{status:?}\n{text}");
    } else {
        assert_eq!(
            status.signal(),
            Some(sig),
            "expected signal termination, got {status:?}\n{text}"
        );
    }
    drop(stdin);
}

#[test]
fn termination_cleanup() {
    // (name, second signal, SIGINT ignored at startup)
    let cases: &[(&str, Option<i32>, bool)] = &[
        ("cleanup", None, false),
        ("secondSignal", Some(libc::SIGTERM), false),
        ("secondIgnoredInterrupt", Some(libc::SIGINT), true),
        ("normal", None, false),
    ];
    std::thread::scope(|scope| {
        #[expect(
            clippy::needless_collect,
            reason = "the cases run at once; a lazy iterator would run them in turn"
        )]
        let runs: Vec<_> = cases
            .iter()
            .map(|&(name, second, ignore_interrupt)| {
                (name, scope.spawn(move || cleanup(name, second, ignore_interrupt)))
            })
            .collect();
        let failures: Vec<String> = runs
            .into_iter()
            .filter_map(|(name, run)| {
                run.join().err().map(|panic| format!("{name}: {}", message(&*panic)))
            })
            .collect();
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    });
}

// The first SIGINT cancels the helper's command, which then waits for one byte of input; the process waits for the
// command to return. With a second signal it ends at once with that signal instead.
fn cleanup(name: &str, second: Option<i32>, ignore_interrupt: bool) {
    let dir = TempDir::new(name);
    let output = dir.path().join("output.txt");
    let (mut child, mut stdin) =
        spawn(helper(&format!("termination:{name}"), ""), dir.path(), &output, ignore_interrupt);
    if name == "normal" {
        let status = wait_for_exit(&mut child, &output);
        assert_eq!(status.code(), Some(42), "{status:?}\n{}", read_output(&output));
        return;
    }
    wait_for_output(&mut child, &output, "ready");
    signal(&child, libc::SIGINT);
    wait_for_output(&mut child, &output, "cancelled");
    if let Some(second) = second {
        signal(&child, second);
    } else {
        stdin.write_all(&[1]).unwrap();
        stdin.flush().unwrap();
    }
    let status = wait_for_exit(&mut child, &output);
    let text = read_output(&output);
    let expected = second.unwrap_or(libc::SIGINT);
    if ignore_interrupt {
        assert_eq!(status.code(), Some(128 + expected), "{status:?}\n{text}");
    } else {
        assert_eq!(
            status.signal(),
            Some(expected),
            "expected signal termination, got {status:?}\n{text}"
        );
    }
    assert_eq!(text.contains("cleanup complete"), second.is_none(), "{text}");
}

// sys.go:75 exec.Command: a mapper started from the command inherits the
// startup mask. Exercise the actual listener in its own process.
#[test]
fn test_spawned_process_gets_the_startup_signal_mask() {
    let output = helper("mapper", "").env(LAUNCH, "default").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed;"));
}

fn check_mapper_mask() {
    let command: Vec<String> =
        ["sh", "-c", "kill -TERM $$; echo survived"].map(str::to_string).to_vec();
    let mut rwc = tsrs_contentmapper::spawn_process(&command, "", None).unwrap();
    let mut out = String::new();
    rwc.reader.read_to_string(&mut out).unwrap();
    let _ = rwc.closer.close();
    assert_eq!(out, "", "the child ran with SIGTERM blocked");
}

// Set dispositions and masks only in a separate process. A caught signal
// resets to its default action on exec, even if the parent shell ignored it.
fn launch(mode: &str, args: &str, ignore_interrupt: bool) -> ! {
    let _handlers = signal_hook::iterator::Signals::new([libc::SIGINT, libc::SIGTERM]).unwrap();
    let mut mask = SigSet::empty();
    mask.add(Signal::SIGINT);
    mask.add(Signal::SIGTERM);
    if matches!(mode, "cli" | "mapper") {
        mask.thread_unblock().unwrap();
    } else {
        // Check that both interrupts still reach the listener when every
        // thread in the new test harness inherits them blocked.
        mask.thread_block().unwrap();
    }
    let mut command = if mode == "cli" {
        let mut tsrs = Command::new(env!("CARGO_BIN_EXE_tsrs"));
        tsrs.args(args.split_whitespace());
        tsrs
    } else {
        helper(mode, args)
    };
    if ignore_interrupt {
        let mut shell = Command::new("sh");
        shell
            .args(["-c", r#"trap '' INT; exec "$@""#, "sh"])
            .arg(command.get_program())
            .args(command.get_args());
        command = shell;
    }
    panic!("failed to exec helper: {}", command.env_remove(LAUNCH).exec());
}

// This test binary, running only `signals_helper`.
fn helper(mode: &str, args: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "sys_unix_test::signals_helper",
            "--nocapture",
            "--test-threads=1",
            "--quiet",
        ])
        .env(HELPER_MODE, mode)
        .env(HELPER_ARGS, args);
    command
}

fn spawn(
    mut command: Command,
    dir: &Path,
    output: &Path,
    ignore_interrupt: bool,
) -> (Child, ChildStdin) {
    let out = File::create(output).unwrap();
    command.current_dir(dir).stdin(Stdio::piped()).stdout(out.try_clone().unwrap()).stderr(out);
    command.env(LAUNCH, if ignore_interrupt { "ignore" } else { "default" });
    let mut child = command.spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    (child, stdin)
}

fn signal(child: &Child, sig: i32) {
    use nix::unistd::Pid;
    kill(Pid::from_raw(child.id() as i32), Signal::try_from(sig).unwrap()).unwrap();
}

fn wait_for_output(child: &mut Child, output: &Path, expected: &str) {
    wait_for(child, output, || read_output(output).contains(expected));
}

fn wait_for(child: &mut Child, output: &Path, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("exited early with {status:?}:\n{}", read_output(output));
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timed out; output:\n{}", read_output(output));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_exit(child: &mut Child, output: &Path) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "timed out waiting for the process to terminate; output:\n{}",
                read_output(output)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// The API's MessagePack output is binary.
fn read_output(output: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(output).unwrap()).into_owned()
}

fn message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(ToString::to_string))
        .unwrap_or_default()
}

fn signal_name(sig: i32) -> &'static str {
    if sig == libc::SIGINT { "interrupt" } else { "terminated" }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("tsrs-signals-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir.canonicalize().unwrap())
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
