// A one-shot `--fast` compilation on 64-bit Linux glibc routes `>= 4 KiB` allocations through the shared packed
// huge-page pool (src/thp_pool.rs). The decision follows the parsed command line, response files included
// (tsrs_execute `one_shot_fast_heap`): `--fast` or `TSRS_FAST=1`, not `--fast false`, `--watch` or `--maxMemory`.
// `TSRS_MEM_SPLIT=1` prints a line when the pool turns on.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const POOL_ON: &str = "tsrs mem split: huge-page pool on";

fn case() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/leaf-alternative-containers")
}

fn tsrs(args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(case())
        .args(["-p", ".", "--noEmit", "--pretty", "false", "--checkers", "2"])
        .args(args);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TSRS_") {
            cmd.env_remove(name);
        }
    }
    cmd.envs(env.iter().copied());
    cmd
}

fn pool_on(args: &[&str], env: &[(&str, &str)]) -> bool {
    let out = tsrs(args, env).env("TSRS_MEM_SPLIT", "1").output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.code().is_some_and(|c| c < 3), "{args:?} {env:?}: {stderr}");
    stderr.lines().any(|l| l == POOL_ON)
}

/// A response file in a fresh temporary directory holding `contents`.
fn response_file(name: &str, contents: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsrs-fast-heap-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("args.rsp");
    std::fs::write(&path, contents).unwrap();
    path
}

#[test]
fn one_shot_fast_turns_the_pool_on() {
    assert!(pool_on(&["--fast"], &[]));
    assert!(pool_on(&["--FAST"], &[]));
    assert!(pool_on(&[], &[("TSRS_FAST", "1")]));
    let build_info =
        std::env::temp_dir().join(format!("tsrs-fast-heap-{}.tsbuildinfo", std::process::id()));
    let build_info = build_info.to_str().unwrap();
    assert!(pool_on(&["--fast", "--incremental", "--tsBuildInfoFile", build_info], &[]));
    let _ = std::fs::remove_file(build_info);
}

#[test]
fn the_pool_stays_off_without_one_shot_fast() {
    assert!(!pool_on(&[], &[]));
    assert!(!pool_on(&["--fast", "false"], &[]));
    assert!(!pool_on(&["--fast", "false"], &[("TSRS_FAST", "1")]));
    assert!(!pool_on(&["--fast"], &[("TSRS_FAST_HEAP_HUGE_PAGES", "0")]));
    assert!(!pool_on(&["--fast", "--maxMemory", "64G"], &[]));
}

#[test]
fn response_files_decide_too() {
    let on = response_file("on", "--fast\n");
    assert!(pool_on(&[&format!("@{}", on.display())], &[]));
    let off = response_file("off", "--fast false\n");
    assert!(!pool_on(&["--fast", &format!("@{}", off.display())], &[]));
}

#[test]
fn watch_mode_from_a_response_file_keeps_the_pool_off() {
    let watch = response_file("watch", "--watch\n");
    let mut child = tsrs(&["--fast", &format!("@{}", watch.display())], &[])
        .env("TSRS_MEM_SPLIT", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let watching =
        stdout.lines().map_while(Result::ok).any(|line| line.contains("Watching for file changes"));
    child.kill().unwrap();
    child.wait().unwrap();
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert!(watching, "no watch cycle: {stderr}");
    assert!(!stderr.lines().any(|l| l == POOL_ON), "{stderr}");
}

#[test]
fn fast_matches_default_output() {
    let default_out = tsrs(&[], &[]).output().unwrap();
    let fast_out = tsrs(&["--fast"], &[]).output().unwrap();
    assert_eq!(fast_out.status.code(), default_out.status.code());
    assert_eq!(fast_out.stdout, default_out.stdout);
}
