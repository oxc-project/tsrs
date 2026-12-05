// `--fast` decides for each program whether to check it the way default mode does, because its interfaces extend each
// other in a loop (tsrs_compiler `ProgramOptions::base_type_cycles_in_go_order`). The project used is
// testdata/regressions/base-type-cycle-reset-indexed-access: single-threaded, tsgo enters its loop at `B` and prints a
// TS2322 in use.ts; `--fast`'s own rule enters at `A` and prints a TS2339 instead (expected.canonical.txt).
// - `-b`: in the same build, a project without a loop keeps `--fast`'s behaviour. It is
//   testdata/regressions/union-too-complex-cross-product, where `--fast` reports a TS2590 tsgo reports only at 3
//   checkers.
// - Incremental: the build info records the decision, and a second `--fast` run reuses it instead of checking again.
//   `-b` skips a project whose build info is up to date without building its program, so the build info also says
//   whether the program was scanned for a loop: a run that scans does not reuse a build that was not, and the other way
//   round.
// - Watch (`-p` and `-b`): each rebuild decides again. Both cases in one project: adding the loop to cycle.ts brings
//   tsgo's error back in use.ts and takes `--fast`'s TS2590 away from the untouched x/zz.ts, and removing it again
//   brings the TS2590 back.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const GO_ERROR: &str = "use.ts(3,7): error TS2322: Type 'ReadB<B, \"a\" | \"b\">' is not assignable to type 'FromA | FromB'.";
const CANONICAL_ERROR: &str =
    "use.ts(1,24): error TS2339: Property 'b' does not exist on type 'A'.";
const LOOP: &str = "interface A extends B { a: FromA; }";
const NO_LOOP: &str = "interface A { a: FromA; }";
const FAST_UNION_ERROR: &str = "x/zz.ts(5,14): error TS2590:";

fn regressions() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("tsrs-base-type-cycle-rebuilds-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// Copies the files of a regressions case's project into `to`, and returns its tsconfig.json.
fn copy_files(case: &str, to: &Path) -> String {
    let from = regressions().join(case);
    let config = std::fs::read_to_string(from.join("tsconfig.json")).unwrap();
    let names = config.split("\"files\":[").nth(1).unwrap().split(']').next().unwrap();
    for name in names.split(',') {
        let file = PathBuf::from(name.trim_matches('"'));
        std::fs::create_dir_all(to.join(&file).parent().unwrap()).unwrap();
        std::fs::copy(from.join(&file), to.join(&file)).unwrap();
    }
    config
}

// Copies a regressions case's project into `to`; `composite`: as a project of a `-b` build.
fn copy_case(case: &str, to: &Path, composite: bool) {
    let mut config = copy_files(case, to);
    if composite {
        config = config.replace(
            "\"noEmit\":true",
            "\"composite\":true,\"emitDeclarationOnly\":true,\"outDir\":\"out\"",
        );
    }
    std::fs::write(to.join("tsconfig.json"), config).unwrap();
}

// `tsrs --fast --singleThreaded` in `dir`: exit status and output. `scan`: false sets `TSRS_BASE_CYCLE_SCAN=0`.
fn run(dir: &Path, args: &[&str], scan: bool) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    command.current_dir(dir).args(args).args(["--fast", "--singleThreaded", "--pretty", "false"]);
    for var in ["TSRS_FAST", "TSRS_CHECKER_ASSIGNMENT", "TSRS_BASE_CYCLE_SCAN"] {
        command.env_remove(var);
    }
    if !scan {
        command.env("TSRS_BASE_CYCLE_SCAN", "0");
    }
    let out = command.output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    (out.status.code().unwrap(), format!("{stdout}{}", String::from_utf8_lossy(&out.stderr)))
}

fn tsrs(dir: &Path, args: &[&str]) -> String {
    let (status, out) = run(dir, args, true);
    assert_eq!(status, 2, "{args:?}: {out}");
    out
}

#[test]
fn build_mode_decides_for_each_project() {
    let dir = scratch("build");
    copy_case("base-type-cycle-reset-indexed-access", &dir.join("cycle"), true);
    copy_case("union-too-complex-cross-product", &dir.join("union"), true);
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{"files":[],"references":[{"path":"cycle"},{"path":"union"}]}"#,
    )
    .unwrap();
    // One builder: the project with the loop is built first.
    let out = tsrs(&dir, &["-b"]);
    assert!(out.contains(&format!("cycle/{GO_ERROR}")), "{out}");
    assert!(!out.contains("error TS2339"), "{out}");
    assert!(out.contains("union/x/zz.ts(5,14): error TS2590:"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn incremental_build_info_keeps_the_decision() {
    let dir = scratch("incremental");
    copy_case("base-type-cycle-reset-indexed-access", &dir, false);
    let types = |out: &str| -> u64 {
        out.lines().find_map(|l| l.strip_prefix("Types:")).unwrap().trim().parse().unwrap()
    };
    let args = ["-p", ".", "--incremental", "--extendedDiagnostics"];
    let first = tsrs(&dir, &args);
    assert!(first.contains(GO_ERROR), "{first}");
    let build_info = std::fs::read_to_string(dir.join("tsconfig.tsbuildinfo")).unwrap();
    assert!(build_info.contains(r#""tsrsPerformance":"base-type-cycle"#), "{build_info}");
    // The second run reports the cached diagnostics: its checker resolves almost no types.
    let second = tsrs(&dir, &args);
    assert!(second.contains(GO_ERROR), "{second}");
    assert!(types(&second) * 10 < types(&first), "{first}\n{second}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn build_mode_reuses_build_info_only_with_the_same_scan() {
    // base-type-cycle-entry: in Go's order spawn.ts has no error (tsgo single-threaded); entered at the first declared
    // member it has a TS2322.
    let dir = scratch("reuse-scanned");
    copy_case("base-type-cycle-entry", &dir, true);
    let (status, out) = run(&dir, &["-b"], true);
    assert_eq!(status, 0, "{out}");
    let (status, out) = run(&dir, &["-b"], false);
    assert!(status == 2 && out.contains("spawn.ts(3,9): error TS2322"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
    // indexed-access-during-base-cycle: the other way round.
    let dir = scratch("reuse-unscanned");
    copy_case("indexed-access-during-base-cycle", &dir, true);
    let (status, out) = run(&dir, &["-b"], false);
    assert_eq!(status, 0, "{out}");
    let (status, out) = run(&dir, &["-b"], true);
    assert!(status == 2 && out.contains("index.ts(18,14): error TS2322"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

struct Watch {
    child: Child,
    lines: Receiver<String>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Watch {
    fn start(dir: &Path, args: &[&str]) -> (Watch, Vec<String>) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .current_dir(dir)
            .args(args)
            .args(["--watch", "--fast", "--singleThreaded", "--pretty", "false"])
            .env_remove("TSRS_FAST")
            .env_remove("TSRS_CHECKER_ASSIGNMENT")
            .env_remove("TSRS_BASE_CYCLE_SCAN")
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
        let watch = Watch { child, lines };
        let first = watch.next_cycle();
        (watch, first)
    }

    // The lines up to the next `Watching for file changes`, then 1.5 s without output.
    fn next_cycle(&self) -> Vec<String> {
        let mut out = Vec::new();
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let left = end.checked_duration_since(Instant::now()).unwrap_or_default();
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let done = line.contains("Watching for file changes");
                    out.push(line);
                    if done {
                        break;
                    }
                }
                Err(error) => {
                    panic!("no `Watching for file changes` line in 60 s ({error}): {out:?}")
                }
            }
        }
        while let Ok(line) = self.lines.recv_timeout(Duration::from_millis(1500)) {
            out.push(line);
        }
        out
    }
}

fn watch_decides_again_on_every_rebuild(name: &str, args: &[&str], composite: bool) {
    let dir = scratch(name);
    copy_files("base-type-cycle-reset-indexed-access", &dir);
    copy_files("union-too-complex-cross-product", &dir);
    let output = if composite {
        r#""composite":true,"emitDeclarationOnly":true,"outDir":"out""#
    } else {
        r#""noEmit":true"#
    };
    let config = format!(
        r#"{{"compilerOptions":{{"strict":true,{output},"target":"es2022","module":"esnext","moduleResolution":"bundler","types":[],"skipDefaultLibCheck":true}},"files":["types.ts","cycle.ts","use.ts","map.ts","x/a.ts","x/zz.ts"]}}"#
    );
    std::fs::write(dir.join("tsconfig.json"), config).unwrap();
    let has = |lines: &[String], text: &str| lines.iter().any(|l| l.contains(text));
    let edit = |file: &str, from: &str, to: &str| {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        assert!(text.contains(from), "{file}: {text}");
        std::fs::write(dir.join(file), text.replace(from, to)).unwrap();
    };
    edit("cycle.ts", LOOP, NO_LOOP);
    let (watch, first) = Watch::start(&dir, args);
    assert!(has(&first, FAST_UNION_ERROR) && !has(&first, GO_ERROR), "{first:?}");
    edit("cycle.ts", NO_LOOP, LOOP);
    let with = watch.next_cycle();
    assert!(has(&with, GO_ERROR) && !has(&with, CANONICAL_ERROR), "{with:?}");
    assert!(!has(&with, FAST_UNION_ERROR), "{with:?}");
    edit("cycle.ts", LOOP, NO_LOOP);
    let without = watch.next_cycle();
    assert!(has(&without, FAST_UNION_ERROR) && !has(&without, GO_ERROR), "{without:?}");
    edit("cycle.ts", NO_LOOP, LOOP);
    let restored = watch.next_cycle();
    assert!(has(&restored, GO_ERROR) && !has(&restored, FAST_UNION_ERROR), "{restored:?}");
    // An edit elsewhere keeps the decision.
    edit("use.ts", "const check", "const checked");
    let other = watch.next_cycle();
    assert!(has(&other, GO_ERROR) && !has(&other, FAST_UNION_ERROR), "{other:?}");
    drop(watch);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn watch_mode_decides_again_on_every_rebuild() {
    watch_decides_again_on_every_rebuild("watch", &["-p", "."], false);
}

#[test]
fn build_watch_mode_decides_again_on_every_rebuild() {
    watch_decides_again_on_every_rebuild("build-watch", &["-b"], true);
}
