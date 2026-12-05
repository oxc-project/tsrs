use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::{Case, Input, REPETITIONS, Result, Settings, invoke, report, summary, write_json};

const SEEDS: usize = 6;
const COUNTS: [usize; 2] = [2, 4];
const FAST_EXPECTED: &str = "expected.fast.txt";
// What `--fast` prints with a named checker assignment, for a fixture whose base types loop (tools/regressions.sh).
const CANONICAL_EXPECTED: &str = "expected.canonical.txt";

// A checked run that schedules are compared with.
struct Reference {
    description: String,
    exit_code: Option<i32>,
    output: String,
}

pub(super) fn selection(root: &Path, selected: &str) -> Result<Vec<String>> {
    let mut all = Vec::new();
    for entry in fs::read_dir(root.join("testdata/regressions"))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.path().join("tsconfig.json").is_file() {
            all.push(entry.file_name().into_string().map_err(|_| "invalid regression name")?);
        }
    }
    all.sort();
    let names: BTreeSet<_> = selected.split(',').collect();
    if selected != "all"
        && (names.len() != selected.split(',').count()
            || names.iter().any(|name| !all.iter().any(|a| a == name)))
    {
        return Err("select unique regression names or all".into());
    }
    all.retain(|name| selected == "all" || names.contains(name.as_str()));
    if all.is_empty() {
        return Err("no regression fixtures selected".into());
    }
    Ok(all)
}

// The cases `run` reports for `fixture` when its reference runs pass.
fn case_count(fixture: &Path) -> usize {
    let runs = 1 + COUNTS.len() * (REPETITIONS + SEEDS);
    if fixture.join(CANONICAL_EXPECTED).is_file() { runs + 1 + COUNTS.len() } else { runs }
}

pub(super) fn run(settings: &Settings, names: &[String]) -> Result<()> {
    let fixture = |name: &str| settings.root.join("testdata/regressions").join(name);
    let expected_cases = names.iter().map(|name| case_count(&fixture(name))).sum();
    let mut cases = Vec::new();
    summary(settings, "regressions", expected_cases, &cases)?;
    for name in names {
        let cwd = fixture(name);
        let input = Input {
            name: name.clone(),
            config: cwd.join("tsconfig.json"),
            cwd,
            identity: serde_json::Value::Null,
            regression: true,
        };
        // These fixtures include intentional canonical-history differences from Go. Keep their checked-in
        // expectations and compare schedules in fast history, as the previous determinism gate did. A case whose
        // fast history differs from Go's keeps what --fast prints in expected.fast.txt (tools/regressions.sh).
        let expected_file =
            if input.cwd.join(FAST_EXPECTED).is_file() { FAST_EXPECTED } else { "expected.txt" };
        let single_flags = ["--singleThreaded", "--fast"];
        let Some(single) = reference(
            settings,
            &input,
            &single_flags,
            "single",
            expected_file,
            "single-threaded",
            &mut cases,
        )?
        else {
            summary(settings, "regressions", expected_cases, &cases)?;
            continue;
        };
        // --fast checks a program whose base types loop the way default mode does (tsrs_checker cyclescan.rs), so
        // an unnamed schedule prints what tsgo prints at its checker count, which can differ from what tsgo prints
        // single-threaded: it is compared with default mode at that count. A named assignment keeps --fast's rule of
        // entering every loop at its member declared first, which no schedule changes: the seeded schedules are
        // compared with a single-threaded run under a named assignment, checked against expected.canonical.txt.
        let cycle = input.cwd.join(CANONICAL_EXPECTED).is_file();
        let canonical = if cycle {
            reference(
                settings,
                &input,
                &[&single_flags[..], &["--checkerAssignment", "locality"]].concat(),
                "canonical",
                CANONICAL_EXPECTED,
                "single-threaded named-assignment",
                &mut cases,
            )?
        } else {
            None
        };
        let named = if cycle { canonical.as_ref() } else { Some(&single) };
        for count in COUNTS {
            let default_mode = if cycle {
                default_mode_reference(settings, &input, count, &mut cases)?
            } else {
                None
            };
            let unnamed = if cycle { default_mode.as_ref() } else { Some(&single) };
            if let Some(unnamed) = unnamed {
                for rep in 1..=REPETITIONS {
                    let label = format!("default-{count}-{rep}");
                    schedule(settings, &input, count, &label, None, unnamed, &mut cases)?;
                }
            }
            if let Some(named) = named {
                for seed in 1..=SEEDS {
                    let label = format!("random-{count}-{seed}");
                    let assignment = Some(format!("random:{seed}"));
                    schedule(settings, &input, count, &label, assignment, named, &mut cases)?;
                }
            }
        }
        summary(settings, "regressions", expected_cases, &cases)?;
    }
    let failed = cases.iter().filter(|case| !case.passed).count();
    println!("determinism regressions: {} cases, {failed} failed", cases.len());
    if failed > 0 {
        return Err(format!("{failed} regression cases failed").into());
    }
    Ok(())
}

// Runs `flags` as `label` and checks its full output against the fixture's committed `expected_file`, ignoring
// trailing newlines as tools/regressions.sh does. Returns the run if it passed.
fn reference(
    settings: &Settings,
    input: &Input,
    flags: &[&str],
    label: &str,
    expected_file: &str,
    description: &str,
    cases: &mut Vec<Case>,
) -> Result<Option<Reference>> {
    let flags: Vec<String> = flags.iter().map(|&flag| flag.into()).collect();
    let mut outcome = invoke(settings, input, &settings.tsrs, &flags, label)?;
    let mut failure = outcome.failure.clone();
    let output = full_output(settings, input, label)?;
    let expected = fs::read_to_string(input.cwd.join(expected_file))?.replace("\r\n", "\n");
    if failure.is_none() && output.trim_end_matches('\n') != expected.trim_end_matches('\n') {
        write_diff(settings, input, label, &expected, &output)?;
        failure =
            Some(format!("{description} output differs from {expected_file}; see {label}.diff"));
        outcome.failure.clone_from(&failure);
        write_json(&settings.out.join(&input.name).join(format!("{label}.json")), &outcome)?;
    }
    let passed = failure.is_none();
    report(cases, input, label, failure);
    if !passed {
        return Ok(None);
    }
    Ok(Some(Reference { description: description.into(), exit_code: outcome.exit_code, output }))
}

// Runs default mode (tsgo's order, without --fast) at `count` checkers. No committed file holds its output: tsgo's
// own output for these fixtures depends on the checker count, and the cycle tests in tsrs_cli pin it per count.
fn default_mode_reference(
    settings: &Settings,
    input: &Input,
    count: usize,
    cases: &mut Vec<Case>,
) -> Result<Option<Reference>> {
    let label = format!("default-mode-{count}");
    let outcome =
        invoke(settings, input, &settings.tsrs, &["--checkers".into(), count.to_string()], &label)?;
    let output = full_output(settings, input, &label)?;
    let passed = outcome.failure.is_none();
    report(cases, input, &label, outcome.failure);
    if !passed {
        return Ok(None);
    }
    Ok(Some(Reference {
        description: format!("{count}-checker default-mode"),
        exit_code: outcome.exit_code,
        output,
    }))
}

// Runs --fast at `count` checkers, with `assignment` if named, as `label`, and compares its full output and exit
// status with `reference`.
fn schedule(
    settings: &Settings,
    input: &Input,
    count: usize,
    label: &str,
    assignment: Option<String>,
    reference: &Reference,
    cases: &mut Vec<Case>,
) -> Result<()> {
    let mut flags = vec!["--checkers".into(), count.to_string(), "--fast".into()];
    if let Some(assignment) = assignment {
        flags.extend(["--checkerAssignment".into(), assignment]);
    }
    let mut outcome = invoke(settings, input, &settings.tsrs, &flags, label)?;
    let mut failure = outcome.failure.clone();
    let actual = full_output(settings, input, label)?;
    if failure.is_none() && (outcome.exit_code != reference.exit_code || actual != reference.output)
    {
        write_diff(settings, input, label, &reference.output, &actual)?;
        failure = Some(format!(
            "output or exit status differs from the {} run (expected {:?}, actual {:?}); see {label}.diff",
            reference.description, reference.exit_code, outcome.exit_code
        ));
        outcome.failure.clone_from(&failure);
        write_json(&settings.out.join(&input.name).join(format!("{label}.json")), &outcome)?;
    }
    report(cases, input, label, failure);
    Ok(())
}

fn full_output(settings: &Settings, input: &Input, label: &str) -> Result<String> {
    let bytes = fs::read(settings.out.join(&input.name).join(format!("{label}.log")))?;
    let output = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    // Normalize the fixture directory before comparing resolution traces, including symlinked workspaces.
    Ok(output
        .replace(input.cwd.to_string_lossy().as_ref(), "<dir>")
        .replace(input.cwd.canonicalize()?.to_string_lossy().as_ref(), "<dir>"))
}

fn write_diff(
    settings: &Settings,
    input: &Input,
    label: &str,
    expected: &str,
    actual: &str,
) -> Result<()> {
    fs::write(
        settings.out.join(&input.name).join(format!("{label}.diff")),
        similar::TextDiff::from_lines(expected, actual)
            .unified_diff()
            .context_radius(3)
            .header("expected", "actual")
            .to_string(),
    )?;
    Ok(())
}
