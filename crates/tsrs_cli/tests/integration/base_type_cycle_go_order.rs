// testdata/base-type-cycles: one project per shape of a loop of base types (two interfaces, or a class and an
// interface, that extend each other through aliases, imports, namespaces, merged declarations, ...). tsgo resolves
// such a loop from whichever member a checker asks about first, so what most projects print depends on its checker
// count; go.txt holds tsgo 7.1.1-rc's output at each setting. `--fast` finds the loop before checking
// (tsrs_checker cyclescan.rs) and checks the program the way default mode does, so it prints what tsgo prints at
// every setting. With the scan off (`TSRS_BASE_CYCLE_SCAN=0`) `--fast` enters every loop at its member declared first
// and prints something else at some setting (at every setting for the shapes where tsgo always enters the loop at
// the other member): each project has a loop the scan has to find.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(dir: &Path, setting: &[&str], scan: bool) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    command.current_dir(dir).args(["-p", ".", "--pretty", "false", "--fast"]).args(setting);
    for var in ["TSRS_FAST", "TSRS_CHECKER_ASSIGNMENT", "TSRS_HISTORY", "TSRS_BASE_CYCLE_SCAN"] {
        command.env_remove(var);
    }
    if !scan {
        command.env("TSRS_BASE_CYCLE_SCAN", "0");
    }
    let out = command.output().unwrap();
    format!("{}exit {}\n", String::from_utf8(out.stdout).unwrap(), out.status.code().unwrap())
}

// go.txt: a `## <setting>` line, then tsgo's output and `exit <status>`, for each setting.
fn go_outputs(dir: &Path) -> Vec<(Vec<String>, String)> {
    let text = std::fs::read_to_string(dir.join("go.txt")).unwrap();
    let mut outputs: Vec<(Vec<String>, String)> = Vec::new();
    for line in text.lines() {
        if let Some(setting) = line.strip_prefix("## ") {
            let args = if setting == "(no option)" {
                Vec::new()
            } else {
                setting.split(' ').map(str::to_string).collect()
            };
            outputs.push((args, String::new()));
        } else if let Some((_, output)) = outputs.last_mut() {
            output.push_str(line);
            output.push('\n');
        }
    }
    outputs
}

fn check_case(dir: &Path) {
    let name = dir.file_name().unwrap().to_string_lossy();
    let outputs = go_outputs(dir);
    assert!(outputs.len() >= 5, "{name}: go.txt has {} settings", outputs.len());
    let mut canonical_differs = false;
    for (setting, go) in &outputs {
        let setting: Vec<&str> = setting.iter().map(String::as_str).collect();
        assert_eq!(&run(dir, &setting, true), go, "{name} --fast {setting:?}");
        canonical_differs |= &run(dir, &setting, false) != go;
    }
    assert!(
        canonical_differs,
        "{name}: --fast without the scan prints what tsgo prints at every setting"
    );
}

#[test]
fn fast_mode_prints_what_tsgo_prints_for_base_type_loops() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/base-type-cycles");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("go.txt").is_file())
        .collect();
    cases.sort();
    assert!(cases.len() >= 22, "{} cases", cases.len());
    // Each case is a few small processes; run the cases on all cores.
    let next = AtomicUsize::new(0);
    let threads =
        std::thread::available_parallelism().map_or(4, std::num::NonZero::get).min(cases.len());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(dir) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    check_case(dir);
                }
            });
        }
    });
}
