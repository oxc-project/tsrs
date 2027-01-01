// `--watch` and `-b --watch` on the real file system of Windows (ReadDirectoryChangesW): after each change, the cycle the
// watch runs must report what a fresh build of the same tree reports.
#![cfg(windows)]

use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

struct Watch {
    child: Child,
    lines: Receiver<String>,
    // Everything the watch printed, with its own decisions (TS_WATCH_DEBUG), for failure messages. The watch's stdout is
    // flushed with each status line only, so the last decisions can be missing.
    log: Vec<String>,
}

impl Watch {
    fn start(dir: &Path, args: &[&str]) -> Watch {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(args)
            .args(["--pretty", "false"])
            .env("TS_WATCH_DEBUG", "1")
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (tx, lines) = channel();
        let stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut watch = Watch { child, lines, log: Vec::new() };
        assert_eq!(watch.next_cycle(), fresh(dir));
        watch
    }

    // The error lines of the next cycle.
    fn next_cycle(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        loop {
            let line = match self.lines.recv_timeout(Duration::from_secs(20)) {
                Ok(line) => line,
                Err(err) => {
                    let what = match err {
                        RecvTimeoutError::Timeout => "no cycle within 20 s".to_string(),
                        RecvTimeoutError::Disconnected => {
                            format!("the watch ended ({:?})", self.child.wait())
                        }
                    };
                    panic!("{what}; watch log:\n{}", self.log.join("\n"));
                }
            };
            self.log.push(line.clone());
            if line.contains("Watching for file changes") {
                errors.sort();
                return errors;
            } else if line.contains("error TS") {
                errors.push(line);
            }
        }
    }

    // Runs cycles until one reports what a fresh build of `dir` does. (A change of several files may take several.)
    fn settles_like_a_fresh_build(&mut self, dir: &Path, errors: usize) {
        let want = fresh(dir);
        assert_eq!(want.len(), errors, "{want:?}");
        self.cycles_until(|got| got == want);
    }

    fn cycles_until(&mut self, done: impl Fn(&[String]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let got = self.next_cycle();
            if done(&got) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "unexpected {got:?}; watch log:\n{}",
                self.log.join("\n")
            );
        }
        self.drain();
    }

    // Skips cycles that repeat a result, and lets the debounce's quiet period pass.
    fn drain(&mut self) {
        while let Ok(line) = self.lines.recv_timeout(Duration::from_millis(700)) {
            self.log.push(line);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fresh(dir: &Path) -> Vec<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["-p", ".", "--pretty", "false", "--noEmit"])
        .env("TSRS_STAT_CACHE_DIR", crate::test_stat_cache_dir())
        .current_dir(dir)
        .output()
        .unwrap();
    let mut errors: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter(|l| l.contains("error TS"))
        .map(str::to_string)
        .collect();
    errors.sort();
    errors
}

// Not under an 8.3 name, which the temporary directory has in CI: the watches of such a project report the real path, and
// `--watch` misses a new file then (tsgo too). `new_files_are_seen_through` tests those paths.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let temp = temp.to_str().unwrap();
    let root = Path::new(temp.strip_prefix(r"\\?\").unwrap_or(temp))
        .join(format!("tsrs-watch-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    // The project's parent is watched too: it must not be the shared temporary directory.
    let dir = root.join("project");
    std::fs::create_dir_all(&dir).unwrap();
    // Package discovery must stop here.
    std::fs::write(dir.join("package.json"), "{}\n").unwrap();
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn remove_project(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

const TSCONFIG: &str = r#"{ "compilerOptions": { "strict": true, "noEmit": true, "types": [], "forceConsistentCasingInFileNames": true }, "include": ["src"] }"#;

fn changes_are_seen(args: &[&str]) {
    let mode = args[0].trim_start_matches('-');
    let dir = project(
        &format!("changes-{mode}"),
        &[
            ("tsconfig.json", TSCONFIG),
            ("src/a.ts", "export const a = 1;\n"),
            ("src/b.ts", "import { a } from './a';\nexport const b: number = a;\n"),
        ],
    );
    let a = dir.join("src/a.ts");
    let mut watch = Watch::start(&dir, args);
    watch.drain();

    // Edit.
    std::fs::write(&a, "export const a = 'x';\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 1);
    // A writer that truncates the file and writes it later: the cycle must not read the empty file (TS2306).
    std::fs::write(&a, "").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(&a, "export const a = 1;\n").unwrap();
    assert_eq!(watch.next_cycle(), Vec::<String>::new(), "{}", watch.log.join("\n"));
    watch.drain();
    // Atomic save.
    std::fs::write(dir.join("src/a.ts.tmp"), "export const a = 'x';\n").unwrap();
    std::fs::rename(dir.join("src/a.ts.tmp"), &a).unwrap();
    watch.settles_like_a_fresh_build(&dir, 1);
    // Delete, then add again.
    std::fs::remove_file(&a).unwrap();
    watch.settles_like_a_fresh_build(&dir, 1);
    std::fs::write(&a, "export const a = 1;\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 0);
    // A new directory with a file.
    std::fs::create_dir(dir.join("src/sub")).unwrap();
    std::fs::write(dir.join("src/sub/c.ts"), "export const c: number = 'x';\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 1);
    std::fs::write(dir.join("src/sub/c.ts"), "export const c: number = 1;\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 0);
    std::fs::write(dir.join("src/sub/c.ts"), "export const c: number = 'x';\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 1);
    std::fs::remove_dir_all(dir.join("src/sub")).unwrap();
    watch.settles_like_a_fresh_build(&dir, 0);
    // A rename that changes only the case.
    std::fs::rename(&a, dir.join("src/A.ts")).unwrap();
    watch.settles_like_a_fresh_build(&dir, 1);
    std::fs::rename(dir.join("src/A.ts"), &a).unwrap();
    watch.settles_like_a_fresh_build(&dir, 0);
    // An edit takes the single-file path again: the event names the file as the program does.
    std::fs::write(&a, "export const a = 2;\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 0);

    drop(watch);
    remove_project(&dir);
}

#[test]
fn changes_are_seen_by_watch() {
    changes_are_seen(&["--watch", "-p", "."]);
}

#[test]
fn changes_are_seen_by_build_watch() {
    changes_are_seen(&["-b", ".", "--watch"]);
}

fn make_junction(link: &Path, target: &Path) {
    let output =
        Command::new("cmd").args(["/c", "mklink", "/J"]).args([link, target]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn edits_through_a_junction(args: &[&str]) {
    // src/shared is a junction to a directory outside the project; edits made through either path are seen.
    let mode = args[0].trim_start_matches('-');
    let shared = project(&format!("junction-target-{mode}"), &[("s.ts", "export const s = 1;\n")]);
    let dir = project(
        &format!("junction-{mode}"),
        &[
            ("tsconfig.json", TSCONFIG),
            ("src/a.ts", "import { s } from './shared/s';\nexport const a: number = s;\n"),
        ],
    );
    make_junction(&dir.join("src").join("shared"), &shared);
    let mut watch = Watch::start(&dir, args);
    watch.drain();

    std::fs::write(shared.join("s.ts"), "export const s = 'x';\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 1);
    std::fs::write(dir.join("src/shared/s.ts"), "export const s = 1;\n").unwrap();
    watch.settles_like_a_fresh_build(&dir, 0);
    drop(watch);
    // The junction itself, not what it points to.
    std::fs::remove_dir(dir.join("src/shared")).unwrap();
    remove_project(&dir);
    remove_project(&shared);
}

#[test]
fn edits_through_a_junction_by_watch() {
    edits_through_a_junction(&["--watch", "-p", "."]);
}

#[test]
fn edits_through_a_junction_by_build_watch() {
    edits_through_a_junction(&["-b", ".", "--watch"]);
}

// `dir` is another path of the project than its real one. The events of a new directory's files have the real path. Only
// `-b --watch`: `--watch` misses such a file, as in tsgo.
fn new_files_are_seen_through(dir: &Path) {
    let mut watch = Watch::start(dir, &["-b", ".", "--watch"]);
    watch.drain();
    let sub = dir.join("src/sub");
    // The file is written after the cycle that the directory starts, or (the delays) while it runs.
    for delay in [None, Some(20), Some(40), Some(80)] {
        std::fs::create_dir(&sub).unwrap();
        match delay {
            None => watch.drain(),
            Some(delay) => std::thread::sleep(Duration::from_millis(delay)),
        }
        std::fs::write(sub.join("c.ts"), "export const c: number = 'x';\n").unwrap();
        watch.settles_like_a_fresh_build(dir, 1);
        std::fs::remove_dir_all(&sub).unwrap();
        watch.settles_like_a_fresh_build(dir, 0);
    }
}

#[test]
fn new_files_are_seen_through_a_junction_by_build_watch() {
    let dir =
        project("alias", &[("tsconfig.json", TSCONFIG), ("src/a.ts", "export const a = 1;\n")]);
    let link = dir.with_file_name("link");
    make_junction(&link, &dir);
    new_files_are_seen_through(&link);
    // The junction itself, not what it points to.
    std::fs::remove_dir(&link).unwrap();
    remove_project(&dir);
}

#[test]
fn new_files_are_seen_through_a_short_name_by_build_watch() {
    let dir = project(
        "short-name",
        &[("tsconfig.json", TSCONFIG), ("src/a.ts", "export const a = 1;\n")],
    );
    // The same path if the drive has no 8.3 names.
    let output = Command::new("cmd")
        .raw_arg(format!("/c for %I in (\"{}\") do @echo %~sI", dir.display()))
        .output()
        .unwrap();
    let short = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    assert!(short.is_dir(), "{short:?}");
    new_files_are_seen_through(&short);
    remove_project(&dir);
}

#[test]
fn a_deleted_and_recreated_directory_is_watched_again() {
    for args in [["--watch", "-p", "."], ["-b", ".", "--watch"]] {
        let dir = project(
            &format!("recreate-{}", args[0].trim_start_matches('-')),
            &[
                ("tsconfig.json", TSCONFIG),
                ("src/a.ts", "export const a = 1;\n"),
                ("src/b.ts", "export const b = 1;\n"),
            ],
        );
        let mut watch = Watch::start(&dir, &args);
        watch.drain();
        // The watch on src ends with it; its nearest ancestor is watched until it is back.
        std::fs::remove_dir_all(dir.join("src")).unwrap();
        // As in tsgo, only `-b --watch` reports the missing inputs (TS18003), and it does so until the config is
        // parsed again: from here on, only the errors in a.ts are compared.
        watch.cycles_until(|errors| {
            args[0] == "--watch" || errors.iter().any(|e| e.contains("TS18003"))
        });
        let in_a = |errors: &[String]| errors.iter().any(|e| e.starts_with("src/a.ts"));
        // The directory appears with its file: a file written just after it can be missed (in tsgo too), when the cycle
        // that the directory started has read it and does not watch it yet.
        let staged = dir.parent().unwrap().join("staged");
        std::fs::create_dir(&staged).unwrap();
        std::fs::write(staged.join("a.ts"), "export const a: number = 'x';\n").unwrap();
        std::fs::rename(&staged, dir.join("src")).unwrap();
        watch.cycles_until(in_a);
        std::fs::write(dir.join("src/a.ts"), "export const a: number = 1;\n").unwrap();
        watch.cycles_until(|errors| !in_a(errors));
        drop(watch);
        remove_project(&dir);
    }
}

#[test]
fn an_upstream_edit_rebuilds_its_dependents() {
    let options = r#""strict": true, "composite": true, "types": [], "outDir": "out""#;
    let dir = project(
        "references",
        &[
            ("lib/tsconfig.json", &format!(r#"{{ "compilerOptions": {{ {options} }} }}"#)),
            ("lib/index.ts", "export const value = 1;\n"),
            (
                "app/tsconfig.json",
                &format!(
                    r#"{{ "compilerOptions": {{ {options} }}, "references": [{{ "path": "../lib" }}] }}"#
                ),
            ),
            (
                "app/main.ts",
                "import { value } from '../lib/index';\nexport const n: number = value;\n",
            ),
        ],
    );
    let app = dir.join("app");
    let mut watch = Watch::start(&app, &["-b", ".", "--watch"]);
    watch.drain();
    std::fs::write(dir.join("lib/index.ts"), "export const value = 'x';\n").unwrap();
    let errors = watch.next_cycle();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("main.ts") && errors[0].contains("TS2322"), "{errors:?}");
    watch.drain();
    std::fs::write(dir.join("lib/index.ts"), "export const value = 2;\n").unwrap();
    assert_eq!(watch.next_cycle(), Vec::<String>::new());
    drop(watch);
    remove_project(&dir);
}
