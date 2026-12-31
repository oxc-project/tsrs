// `TSRS_MEM_SPLIT=1` in a watch session: the reports must not walk the allocator's pages. The walk collects frees on
// pages other threads own, and the file watcher's threads (`fswatch-debounce`) allocate during every build, so it
// corrupted their free lists. A one-shot run still walks.
#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const WALKED: &str = "MiB resident in the pages' areas";
const SKIPPED: &str = "heap (allocator walk): skipped";

struct Session(Child);

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("tsrs-watch-mem-split-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{ "compilerOptions": { "composite": true, "rootDir": "src", "outDir": "out" }, "include": ["src"] }"#,
    )
    .unwrap();
    std::fs::write(dir.join("src/index.ts"), "export const value: number = 1;\n").unwrap();
    dir
}

fn tsrs(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    command.args(args).current_dir(dir).env("TSRS_MEM_SPLIT", "1");
    command
}

// Reads stderr until `reports` allocator lines (walked or skipped) came, and returns them.
fn heap_lines(lines: &Receiver<String>, reports: usize) -> Vec<String> {
    let end = Instant::now() + Duration::from_secs(60);
    let mut heap = Vec::new();
    while heap.len() < reports {
        let left = end.saturating_duration_since(Instant::now());
        let line = lines.recv_timeout(left).unwrap_or_else(|error| {
            panic!("{} of {reports} reports in 60 s ({error}): {heap:?}", heap.len())
        });
        if line.contains("heap (allocator walk)") {
            heap.push(line);
        }
    }
    heap
}

fn watch_skips_walk(name: &str, args: &[&str]) {
    let dir = scratch(name);
    let mut session = Session(
        tsrs(&dir, args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("run tsrs"),
    );
    let (tx, lines) = channel();
    let stderr = session.0.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let (ready_tx, ready) = channel();
    let stdout = session.0.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("Watching for file changes") {
                let _ = ready_tx.send(());
            }
        }
    });
    let mut heap = heap_lines(&lines, 1);
    // The watches run once the first build has reported its status.
    ready.recv_timeout(Duration::from_secs(60)).expect("the first build did not finish");
    // `-b` builds again only if an input is newer than the outputs. Linux takes file times from a clock that ticks every
    // few milliseconds, so an edit right after the build can get the time of the outputs.
    std::thread::sleep(Duration::from_millis(100));
    std::fs::write(dir.join("src/index.ts"), "export const value: number = 22;\n").unwrap();
    heap.extend(heap_lines(&lines, 1));
    drop(session);
    assert!(heap.iter().all(|line| line.contains(SKIPPED)), "{heap:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn watch_reports_skip_the_allocator_walk() {
    watch_skips_walk("p", &["-p", ".", "-w"]);
}

#[test]
fn build_watch_reports_skip_the_allocator_walk() {
    // One builder: more of them print no program reports.
    watch_skips_walk("b", &["-b", "--watch", "--builders", "1"]);
}

#[cfg(not(feature = "system-alloc"))]
#[test]
fn one_shot_reports_walk_the_allocator() {
    let dir = scratch("one-shot");
    let out = tsrs(&dir, &["-p", "."]).output().expect("run tsrs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{:?}\n{stderr}", out.status);
    let reports = stderr.matches("tsrs mem split: ").count();
    assert!(reports >= 2, "{stderr}");
    assert_eq!(stderr.matches(WALKED).count(), reports, "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}
