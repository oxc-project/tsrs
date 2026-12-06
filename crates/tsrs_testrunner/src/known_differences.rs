// tsrs-only: testdata/known-differences.txt names the baselines where tsrs's output differs from the reference for a
// documented reason. The comparison still runs: a listed baseline that differs is reported as `known` (never as a
// pass), and one listed as `expected` that matches is `stale`, which fails the run so the list can't outlive the
// difference. The file's header describes the format.

use std::sync::LazyLock;

use rustc_hash::FxHashMap;

use crate::baseline::Class;

pub const LIST: &str = "testdata/known-differences.txt";

// The baseline kinds an entry can name: `errors` is the `.errors.txt` baseline, the others are report::EXTRA_EXTS.
const BASELINES: [&str; 6] = ["errors", "types", "symbols", "js", "js.map", "sourcemap.txt"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    // Go's check history (`TSRS_HISTORY=go`, the raw `tsrs-test` default and the gate's `go` run).
    Go,
    // Canonical history: fast mode (the gate's `default` run and its scheduling sweep).
    Fast,
    All,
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
    // The output depends on scheduling: it may differ or match, run to run.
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
}

impl Entry {
    pub fn applies_to(&self, mode: Mode) -> bool {
        self.mode.includes(mode)
    }
}

// Parses the list. `exists` says whether a repository path that a reason cites exists.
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
        if !BASELINES.contains(&baseline) {
            return Err(format!(
                "{LIST}:{line}: unknown baseline `{baseline}` ({})",
                BASELINES.join(", ")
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
        if let Some(other) =
            entries.iter().find(|e| e.id == id && e.baseline == baseline && e.mode.includes(mode))
        {
            return Err(format!(
                "{LIST}:{line}: {id} {baseline} is already listed for this mode on line {}",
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
        });
    }
    Ok(entries)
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
}

// The class to report for a compared baseline with entry `entry`: a difference (`fail` or `codes`) becomes `known`, a
// match of an `expected` entry becomes `stale`. Crashes, timeouts and skips are reported as they are.
pub fn reclassify(class: Class, entry: Option<&Entry>) -> Class {
    match (class, entry) {
        (Class::Fail | Class::Codes, Some(_)) => Class::Known,
        (Class::Pass, Some(entry)) if entry.kind == Kind::Expected => Class::Stale,
        _ => class,
    }
}

// The run's mode: Go's check history or fast mode's canonical one.
pub fn current_mode() -> Mode {
    if tsrs_core::compat::go_compatible_history() { Mode::Go } else { Mode::Fast }
}

// The repository's list, loaded once. A malformed list stops the run.
pub fn load() -> &'static KnownDifferences {
    static LOADED: LazyLock<KnownDifferences> = LazyLock::new(|| {
        let root = crate::compiler_runner::repo_root();
        let text = tsrs_core::utf8::read_to_string(root.join(LIST))
            .unwrap_or_else(|error| fail(&format!("{LIST}: {error}")));
        let entries =
            parse(&text, &|path| root.join(path).is_file()).unwrap_or_else(|error| fail(&error));
        KnownDifferences::new(entries)
    });
    &LOADED
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2)
}
