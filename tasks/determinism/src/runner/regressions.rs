use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::{
    Case, Input, Outcome, REPETITIONS, Result, Settings, invoke, report, summary, write_json,
};

pub(super) const SEEDS: usize = 6;
const FAST_EXPECTED: &str = "expected.fast.txt";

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

pub(super) fn run(settings: &Settings, names: &[String]) -> Result<()> {
    let mut cases = Vec::new();
    summary(settings, "regressions", names.len(), &cases)?;
    for name in names {
        let cwd = settings.root.join("testdata/regressions").join(name);
        let input = Input {
            name: name.clone(),
            config: cwd.join("tsconfig.json"),
            cwd,
            identity: serde_json::Value::Null,
            regression: true,
        };
        // Default mode prints what Go prints: expected.txt is Go's single-threaded output.
        check_expected(
            settings,
            &mut cases,
            &input,
            &["--singleThreaded".into()],
            "default",
            "expected.txt",
        )?;
        // A case whose fast history differs from Go's keeps what --fast prints in expected.fast.txt
        // (tools/regressions.sh). The schedules below are compared in fast history, as the previous determinism
        // gate did.
        let expected_file =
            if input.cwd.join(FAST_EXPECTED).is_file() { FAST_EXPECTED } else { "expected.txt" };
        let (reference, output, failure) = check_expected(
            settings,
            &mut cases,
            &input,
            &["--singleThreaded".into(), "--fast".into()],
            "single",
            expected_file,
        )?;
        if failure.is_none() {
            for count in [2, 4] {
                let variants = (1..=REPETITIONS)
                    .map(|rep| (format!("default-{count}-{rep}"), None))
                    .chain((1..=SEEDS).map(|seed| {
                        (format!("random-{count}-{seed}"), Some(format!("random:{seed}")))
                    }));
                for (label, assignment) in variants {
                    let mut flags = vec!["--checkers".into(), count.to_string(), "--fast".into()];
                    if let Some(assignment) = assignment {
                        flags.extend(["--checkerAssignment".into(), assignment]);
                    }
                    let mut outcome = invoke(settings, &input, &settings.tsrs, &flags, &label)?;
                    let mut failure = outcome.failure.clone();
                    let actual = full_output(settings, &input, &label)?;
                    if failure.is_none()
                        && (outcome.exit_code != reference.exit_code || actual != output)
                    {
                        write_diff(settings, &input, &label, &output, &actual)?;
                        failure = Some(format!(
                            "output or exit status differs from single-threaded (expected {:?}, actual {:?}); see {label}.diff",
                            reference.exit_code, outcome.exit_code
                        ));
                        outcome.failure.clone_from(&failure);
                        write_json(
                            &settings.out.join(name).join(format!("{label}.json")),
                            &outcome,
                        )?;
                    }
                    report(&mut cases, &input, &label, failure);
                }
            }
        }
        summary(settings, "regressions", names.len(), &cases)?;
    }
    let failed = cases.iter().filter(|case| !case.passed).count();
    println!("determinism regressions: {} cases, {failed} failed", cases.len());
    if failed > 0 {
        return Err(format!("{failed} regression cases failed").into());
    }
    Ok(())
}

/// Runs the fixture with `flags` and compares the output with `expected_file`. Returns the outcome, the output and
/// the failure, which `report` has recorded.
fn check_expected(
    settings: &Settings,
    cases: &mut Vec<Case>,
    input: &Input,
    flags: &[String],
    label: &str,
    expected_file: &str,
) -> Result<(Outcome, String, Option<String>)> {
    let mut outcome = invoke(settings, input, &settings.tsrs, flags, label)?;
    let mut failure = outcome.failure.clone();
    let output = full_output(settings, input, label)?;
    let expected = fs::read_to_string(input.cwd.join(expected_file))?.replace("\r\n", "\n");
    if failure.is_none() && output.trim_end_matches('\n') != expected.trim_end_matches('\n') {
        write_diff(settings, input, label, &expected, &output)?;
        failure =
            Some(format!("single-threaded output differs from {expected_file}; see {label}.diff"));
        outcome.failure.clone_from(&failure);
        write_json(&settings.out.join(&input.name).join(format!("{label}.json")), &outcome)?;
    }
    report(cases, input, label, failure.clone());
    Ok((outcome, output, failure))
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
