// `--watch` and `-b --watch` on the real file system of Linux (inotify). The macOS tests (watch_macos.rs) do not run in
// CI.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

struct Watch {
    child: Child,
    lines: Receiver<String>,
    // The watch's own decisions (TS_WATCH_DEBUG), for failure messages.
    log: Vec<String>,
}

impl Watch {
    fn spawn(dir: &Path, args: &[&str]) -> Watch {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(args)
            .args(["--pretty", "false"])
            .env("TS_WATCH_DEBUG", "1")
            .env_remove("TSRS_FAST")
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (tx, lines) = channel();
        let stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Watch { child, lines, log: Vec::new() }
    }

    // The error lines of the next cycle, once it printed its status line.
    fn next_cycle(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("no cycle; watch log:\n{}", self.log.join("\n")));
            if line.starts_with("[watch] ") {
                self.log.push(line);
            } else if line.contains("File change detected") || line.contains("Starting compilation")
            {
                errors.clear();
            } else if line.contains("Watching for file changes") {
                return errors;
            } else if line.contains("error TS") {
                errors.push(line);
            }
        }
    }

    // Fails if a cycle starts within `quiet`.
    fn assert_idle(&mut self, quiet: Duration) {
        let deadline = Instant::now() + quiet;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.lines.recv_timeout(left) {
                Ok(line) if line.starts_with("[watch] ") => self.log.push(line),
                Ok(line) => assert!(
                    !line.contains("File change detected"),
                    "a second cycle started: {line}; watch log:\n{}",
                    self.log.join("\n")
                ),
                Err(RecvTimeoutError::Timeout) => return,
                Err(RecvTimeoutError::Disconnected) => panic!(
                    "tsrs exited while the watch should be idle; watch log:\n{}",
                    self.log.join("\n")
                ),
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn project(name: &str, files: usize) -> PathBuf {
    let root = std::env::temp_dir().join(format!("tsrs-watch-linux-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("project");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    // Package discovery stops here.
    std::fs::write(dir.join("package.json"), "{}\n").unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{ "compilerOptions": { "strict": true, "noEmit": true, "types": [] }, "include": ["src"] }"#,
    )
    .unwrap();
    std::fs::write(dir.join("src/a.ts"), "export const a = 1;\n").unwrap();
    for i in 0..files {
        std::fs::write(dir.join(format!("src/f{i}.ts")), format!("export const f{i} = {i};\n"))
            .unwrap();
    }
    dir
}

// A save made as soon as the first build reported runs one cycle. The watches start after the first build, so tsrs
// queues the files changed during it (`queue_files_changed_during_build`, orchestrator.rs `queue_files_changed_since`).
// `--watch` once did that after printing "Watching for file changes.": a save made then could be taken by that rescan,
// which started a cycle at once, and again by its own event, which started a second one. Which check sees it depends
// on the project's size. With one file, the event came once that cycle had started and ran a second one (8 of 10
// runs). With 2000 files, the rescan reached the saved file after the save in every run, but the event came before the
// first cycle took the rescan's change, and both ran in one cycle. With the rescan before the status line, no save made
// after it can be taken.
#[test]
fn a_save_right_after_the_first_build_runs_one_cycle() {
    for (mode, args, files) in [
        ("watch", &["--watch", "-p", "."][..], 0),
        ("watch", &["--watch", "-p", "."], 2000),
        ("build-watch", &["-b", ".", "--watch"], 0),
        ("build-watch", &["-b", ".", "--watch"], 2000),
    ] {
        let name = format!("{mode}-{files}");
        let dir = project(&name, files);
        let mut watch = Watch::spawn(&dir, args);
        let first = watch.next_cycle();
        assert!(first.is_empty(), "{name}: {first:?}");
        std::fs::write(dir.join("src/a.ts"), "export const a: number = 'x';\n").unwrap();
        let errors = watch.next_cycle();
        assert!(
            errors.len() == 1 && errors[0].contains("src/a.ts") && errors[0].contains("TS2322"),
            "{name}: {errors:?}; watch log:\n{}",
            watch.log.join("\n")
        );
        watch.assert_idle(Duration::from_secs(1));
        assert!(
            !watch.log.iter().any(|line| line.contains("changed during the build")),
            "{name}: a save made after the first build was taken as one made during it; watch log:\n{}",
            watch.log.join("\n")
        );
        drop(watch);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}

// After a cycle a thread computes the signatures of the files' declarations (`start_signature_job` in watcher.rs and
// orchestrator.rs). When one checker has all of the files, that thread emits their declarations itself, and its 2 MB
// stack overflowed on this file, which a one-shot compilation accepts. Nothing cancels the thread here: tsrs reports
// what it stored, or dies.
#[test]
fn a_deep_declaration_fits_the_signature_threads_stack() {
    for (mode, args) in
        [("watch", &["--watch", "-p", "."][..]), ("build-watch", &["-b", ".", "--watch"])]
    {
        let name = format!("deep-{mode}");
        let dir = project(&name, 0);
        std::fs::write(
            dir.join("tsconfig.json"),
            r#"{ "compilerOptions": { "strict": true, "noEmit": true, "incremental": true, "types": [] }, "include": ["src"] }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("src/a.ts"),
            format!("export const deep = {}1;\n", "() => ".repeat(2000)),
        )
        .unwrap();
        let mut watch = Watch::spawn(&dir, args);
        let first = watch.next_cycle();
        assert!(first.is_empty(), "{name}: {first:?}");
        while !watch
            .log
            .last()
            .is_some_and(|line| line.starts_with("[watch] stored 1 declaration signature(s)"))
        {
            let line = watch.lines.recv_timeout(Duration::from_secs(60)).unwrap_or_else(|error| {
                panic!(
                    "{name}: no signature stored ({error}); watch log:\n{}",
                    watch.log.join("\n")
                )
            });
            watch.log.push(line);
        }
        drop(watch);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
