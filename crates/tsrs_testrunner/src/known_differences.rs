// tsrs-only: testdata/known-differences.txt names the baselines where tsrs's output differs from the reference for a
// documented reason, and testdata/known-differences/ holds the outputs each entry accepts instead of the reference. The
// comparison still runs: a listed baseline whose output is byte for byte one its entry accepts is reported as `known`
// (never as a pass), any other difference fails as it would unlisted, and one listed as `expected` that matches the
// reference is `stale`, which fails the run so the list can't outlive the difference. Only a compared output is
// reclassified (worker.rs): a crash, timeout or harness error (a checkorderfuzz divergence, a fatal option) on a listed
// test fails. The list's header describes the format.

use std::path::Path;
use std::sync::LazyLock;

use rustc_hash::FxHashMap;

use crate::baseline::Class;

pub const LIST: &str = "testdata/known-differences.txt";
// The accepted outputs: <OUTPUTS>/<suite>/<variant>/<label>.<extension>, one file per output.
pub const OUTPUTS: &str = "testdata/known-differences";

// The baseline kinds an entry can name, with the extension of their files: `errors` is the `.errors.txt` baseline, the
// others are report::EXTRA_EXTS.
const BASELINES: [(&str, &str); 6] = [
    ("errors", "errors.txt"),
    ("types", "types"),
    ("symbols", "symbols"),
    ("js", "js"),
    ("js.map", "js.map"),
    ("sourcemap.txt", "sourcemap.txt"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    // Go's check history (`TSRS_HISTORY=go`, the raw `tsrs-test` default and the gate's `go` run).
    Go,
    // Fast mode's default configuration, the one testdata/fast-baselines is for (compiler_runner.rs
    // `fast_default_configuration`): canonical history, parallel programs, the harness's checker count and no named
    // assignment. The gate's `default` run.
    Fast,
    // An entry for every run.
    All,
    // A run in neither configuration: canonical history with single-threaded programs (`TSRS_FAST=1` alone), a
    // `--checkers` count or a named assignment (the gate's scheduling sweep). Only `all` entries apply to it; no entry
    // has it.
    Other,
}

impl Mode {
    fn includes(self, other: Mode) -> bool {
        self == Mode::All || other == Mode::All || self == other
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    // The baseline differs in every run of this mode; matching the reference makes the entry stale.
    Expected,
    // The output depends on scheduling: it may match the reference or be one of the accepted outputs, run to run.
    Varies,
}

#[derive(Debug)]
pub struct Entry {
    pub id: String,
    pub baseline: String,
    pub mode: Mode,
    pub kind: Kind,
    pub reason: String,
    pub line: usize,
    // The outputs the entry accepts instead of the reference, with their labels (`read_outputs`).
    pub outputs: Vec<(String, Vec<u8>)>,
}

impl Entry {
    pub fn applies_to(&self, mode: Mode) -> bool {
        self.mode.includes(mode)
    }

    // The extension of the entry's files in OUTPUTS/<suite>/<variant>/.
    pub fn extension(&self) -> &'static str {
        BASELINES.iter().find(|(name, _)| *name == self.baseline).map_or("", |&(_, ext)| ext)
    }

    // The label of the accepted output that `actual` is, byte for byte.
    pub fn accepted(&self, actual: &str) -> Option<&str> {
        self.outputs
            .iter()
            .find(|(_, output)| output.as_slice() == actual.as_bytes())
            .map(|(label, _)| label.as_str())
    }
}

// Parses the list. `exists` says whether a repository path that a reason cites exists. The entries have no outputs
// until `read_outputs`.
pub fn parse(text: &str, exists: &dyn Fn(&str) -> bool) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.splitn(5, char::is_whitespace).map(str::trim);
        let mut next = || fields.next().filter(|field| !field.is_empty());
        let (Some(id), Some(baseline), Some(mode), Some(kind), Some(reason)) =
            (next(), next(), next(), next(), next())
        else {
            return Err(format!(
                "{LIST}:{line}: expected `<suite/test> <baseline> <mode> <kind> <reason>`"
            ));
        };
        if !id.contains('/') {
            return Err(format!("{LIST}:{line}: `{id}` is not a test id (<suite>/<variant>)"));
        }
        if !BASELINES.iter().any(|(name, _)| *name == baseline) {
            let names: Vec<&str> = BASELINES.iter().map(|(name, _)| *name).collect();
            return Err(format!(
                "{LIST}:{line}: unknown baseline `{baseline}` ({})",
                names.join(", ")
            ));
        }
        let mode = match mode {
            "go" => Mode::Go,
            "fast" => Mode::Fast,
            "all" => Mode::All,
            _ => return Err(format!("{LIST}:{line}: unknown mode `{mode}` (go, fast, all)")),
        };
        let kind = match kind {
            "expected" => Kind::Expected,
            "varies" => Kind::Varies,
            _ => return Err(format!("{LIST}:{line}: unknown kind `{kind}` (expected, varies)")),
        };
        let cited: Vec<&str> = reason
            .split(|c: char| c.is_whitespace() || "()[],;".contains(c))
            .map(|word| word.split('#').next().unwrap_or(word))
            .filter(|word| {
                (word.starts_with("docs/") || word.starts_with("notes/"))
                    && std::path::Path::new(word).extension().is_some_and(|ext| ext == "md")
            })
            .collect();
        if cited.is_empty() {
            return Err(format!(
                "{LIST}:{line}: the reason must cite the docs/ or notes/ page that explains the difference"
            ));
        }
        if let Some(missing) = cited.iter().find(|path| !exists(path)) {
            return Err(format!("{LIST}:{line}: {missing} does not exist"));
        }
        // One entry per baseline: the files in OUTPUTS/<suite>/<variant>/ are its accepted outputs in every mode.
        if let Some(other) = entries.iter().find(|e| e.id == id && e.baseline == baseline) {
            return Err(format!(
                "{LIST}:{line}: {id} {baseline} is already listed on line {}",
                other.line
            ));
        }
        entries.push(Entry {
            id: id.to_string(),
            baseline: baseline.to_string(),
            mode,
            kind,
            reason: reason.to_string(),
            line,
            outputs: Vec::new(),
        });
    }
    Ok(entries)
}

// Reads the entries' accepted outputs from `dir` (OUTPUTS): each file of <dir>/<suite>/<variant>/ is
// `<label>.<extension>` (a label without dots) and belongs to the entry for that test and baseline. A file no entry
// takes, or an entry without a file, is an error, so the list and the outputs can't drift apart.
pub fn read_outputs(entries: &mut [Entry], dir: &Path) -> Result<(), String> {
    let shown = |path: &Path| match path.strip_prefix(dir) {
        Ok(relative) => format!("{OUTPUTS}/{}", relative.display()),
        Err(_) => path.display().to_string(),
    };
    let children = |path: &Path| -> Result<Vec<std::path::PathBuf>, String> {
        let mut paths = std::fs::read_dir(path)
            .and_then(|read| {
                read.map(|entry| entry.map(|e| e.path())).collect::<Result<Vec<_>, _>>()
            })
            .map_err(|error| format!("{}: {error}", shown(path)))?;
        paths.sort();
        Ok(paths)
    };
    let suites = if dir.is_dir() { children(dir)? } else { Vec::new() };
    for suite_dir in suites {
        for variant_dir in children(&suite_dir)? {
            for file in children(&variant_dir)? {
                let (Some(suite), Some(variant), Some(name)) = (
                    suite_dir.file_name().and_then(|n| n.to_str()),
                    variant_dir.file_name().and_then(|n| n.to_str()),
                    file.file_name().and_then(|n| n.to_str()),
                ) else {
                    return Err(format!(
                        "{}: not <suite>/<variant>/<label>.<extension>",
                        shown(&file)
                    ));
                };
                let id = format!("{suite}/{variant}");
                let entry = name.split_once('.').filter(|(label, _)| !label.is_empty()).and_then(
                    |(label, extension)| {
                        let entry = entries
                            .iter_mut()
                            .find(|entry| entry.id == id && entry.extension() == extension)?;
                        Some((label, entry))
                    },
                );
                let Some((label, entry)) = entry else {
                    return Err(format!(
                        "{}: no entry of {LIST} accepts it (a file is <label>.<extension> of a listed baseline of \
                         {id})",
                        shown(&file)
                    ));
                };
                let output =
                    std::fs::read(&file).map_err(|error| format!("{}: {error}", shown(&file)))?;
                entry.outputs.push((label.to_string(), output));
            }
        }
    }
    if let Some(entry) = entries.iter().find(|entry| entry.outputs.is_empty()) {
        return Err(format!(
            "{LIST}:{}: {} {} has no accepted output; add {OUTPUTS}/{}/<label>.{}",
            entry.line,
            entry.id,
            entry.baseline,
            entry.id,
            entry.extension()
        ));
    }
    Ok(())
}

pub struct KnownDifferences {
    entries: Vec<Entry>,
    by_baseline: FxHashMap<(String, String), Vec<usize>>,
}

impl KnownDifferences {
    pub fn new(entries: Vec<Entry>) -> KnownDifferences {
        let mut by_baseline: FxHashMap<(String, String), Vec<usize>> = FxHashMap::default();
        for (index, entry) in entries.iter().enumerate() {
            by_baseline.entry((entry.id.clone(), entry.baseline.clone())).or_default().push(index);
        }
        KnownDifferences { entries, by_baseline }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    // The entry for baseline `baseline` of test `id` in `mode`, if the list has one.
    pub fn find(&self, id: &str, baseline: &str, mode: Mode) -> Option<&Entry> {
        self.by_baseline
            .get(&(id.to_string(), baseline.to_string()))?
            .iter()
            .map(|&index| &self.entries[index])
            .find(|entry| entry.applies_to(mode))
    }

    // `reclassify` for baseline `baseline` of test `id`, compared with the reference as `class`, in `mode`.
    pub fn classify(
        &self,
        id: &str,
        baseline: &str,
        mode: Mode,
        class: Class,
        actual: &str,
    ) -> Class {
        reclassify(class, self.find(id, baseline, mode), actual)
    }
}

// The class to report for a compared baseline whose output `actual` compared with the reference as `class`, with entry
// `entry`: a difference (`fail` or `codes`) whose output the entry accepts becomes `known`, and a match of an
// `expected` entry becomes `stale`. Any other output keeps its class, so a listed baseline still fails on an output the
// entry doesn't accept. Only compared outputs come here: crashes, timeouts, skips and harness errors keep their class.
pub fn reclassify(class: Class, entry: Option<&Entry>, actual: &str) -> Class {
    match (class, entry) {
        (Class::Fail | Class::Codes, Some(entry)) if entry.accepted(actual).is_some() => {
            Class::Known
        }
        (Class::Pass, Some(entry)) if entry.kind == Kind::Expected => Class::Stale,
        _ => class,
    }
}

// The run's mode: Go's check history, fast mode's default configuration, or another fast-mode configuration.
pub fn current_mode() -> Mode {
    if tsrs_core::compat::go_compatible_history() {
        Mode::Go
    } else if crate::compiler_runner::fast_default_configuration() {
        Mode::Fast
    } else {
        Mode::Other
    }
}

// The repository's list with its accepted outputs, loaded once. A malformed list stops the run.
pub fn load() -> &'static KnownDifferences {
    static LOADED: LazyLock<KnownDifferences> = LazyLock::new(|| {
        let root = crate::compiler_runner::repo_root();
        let text = tsrs_core::utf8::read_to_string(root.join(LIST))
            .unwrap_or_else(|error| fail(&format!("{LIST}: {error}")));
        let mut entries =
            parse(&text, &|path| root.join(path).is_file()).unwrap_or_else(|error| fail(&error));
        read_outputs(&mut entries, &root.join(OUTPUTS)).unwrap_or_else(|error| fail(&error));
        KnownDifferences::new(entries)
    });
    &LOADED
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2)
}
