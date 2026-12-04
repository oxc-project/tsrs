// internal/testutil/baseline (comparison semantics of writeComparison) plus result classification.

use std::sync::LazyLock;

use regex::Regex;

pub const NO_CONTENT: &str = "<no content>";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Class {
    Pass,
    Codes,
    Fail,
    Crash,
    Timeout,
    Skip,
}

impl Class {
    pub(crate) const ALL: [Class; 6] =
        [Class::Pass, Class::Codes, Class::Fail, Class::Crash, Class::Timeout, Class::Skip];

    pub fn as_str(self) -> &'static str {
        match self {
            Class::Pass => "pass",
            Class::Codes => "codes",
            Class::Fail => "fail",
            Class::Crash => "crash",
            Class::Timeout => "timeout",
            Class::Skip => "skip",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Class> {
        Class::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

// writeComparison: the baseline passes when the generated content equals the reference (a missing
// reference reads as NoContent), except that a reference file that exists must not be matched by NoContent.
pub(crate) fn baseline_matches(expected: Option<&str>, actual: &str) -> bool {
    let found_expected = expected.is_some();
    let expected = expected.unwrap_or(NO_CONTENT);
    expected == actual && !(actual == NO_CONTENT && found_expected)
}

static HEADER_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(\S.*?)\(([0-9]+),([0-9]+)\): )?(error|warning|suggestion|message) TS([0-9]+): ",
    )
    .unwrap()
});
static PRETTY_HEADER_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(\S.*?):([0-9]+):([0-9]+) - )?(error|warning|suggestion|message) TS([0-9]+): ")
        .unwrap()
});
static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new("\u{1b}\\[[0-9;]*m").unwrap());

// The multiset of (file, line, col, category, code) from the summary lines at the top of an error baseline.
pub fn diagnostic_keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    if text == NO_CONTENT {
        return keys;
    }
    keys.extend(text.split("\r\n").take_while(|line| !line.starts_with("==== ")).filter_map(
        |line| {
            if line.starts_with("==== ") {
                return None;
            }
            let (re, line) = if line.contains('\u{1b}') {
                (&*PRETTY_HEADER_LINE, ANSI.replace_all(line, ""))
            } else {
                (&*HEADER_LINE, line.into())
            };
            if let Some(c) = re.captures(&line) {
                return Some(format!(
                    "{}({},{}) {} TS{}",
                    c.get(1).map_or("", |m| m.as_str()),
                    c.get(2).map_or("", |m| m.as_str()),
                    c.get(3).map_or("", |m| m.as_str()),
                    &c[4],
                    &c[5]
                ));
            }

            None
        },
    ));
    keys.sort();
    keys
}

pub fn classify(expected: Option<&str>, actual: &str) -> Class {
    if baseline_matches(expected, actual) {
        return Class::Pass;
    }
    if diagnostic_keys(expected.unwrap_or(NO_CONTENT)) == diagnostic_keys(actual) {
        return Class::Codes;
    }
    Class::Fail
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

// A one-line description of the first differing line, for summaries.
pub(crate) fn first_difference(expected: Option<&str>, actual: &str) -> String {
    let expected = expected.unwrap_or(NO_CONTENT);
    let e: Vec<&str> = expected.split('\n').collect();
    let a: Vec<&str> = actual.split('\n').collect();
    if let Some(result) = (0..e.len().max(a.len())).find_map(|i| {
        let el = e.get(i).map(|l| l.trim_end_matches('\r'));
        let al = a.get(i).map(|l| l.trim_end_matches('\r'));
        if el != al {
            return Some(format!(
                "L{}: -{} +{}",
                i + 1,
                el.map_or("<eof>".to_string(), |l| truncate(l, 120)),
                al.map_or("<eof>".to_string(), |l| truncate(l, 120))
            ));
        }

        None
    }) {
        return result;
    }
    "line endings differ".to_string()
}

pub fn unified_diff(expected: Option<&str>, actual: &str, name: &str) -> String {
    let expected = expected.unwrap_or(NO_CONTENT);
    let exp = expected.replace("\r\n", "\n");
    let act = actual.replace("\r\n", "\n");
    let diff = similar::TextDiff::from_lines(&exp, &act);
    diff.unified_diff()
        .context_radius(3)
        .header(&format!("expected/{name}"), &format!("actual/{name}"))
        .to_string()
}

// The file header and first `@@` hunk of a unified diff.
pub fn first_hunk(diff: &str) -> String {
    let mut out = String::new();
    let mut hunks = 0;
    for line in diff.split_inclusive('\n') {
        if line.starts_with("@@") {
            hunks += 1;
            if hunks > 1 {
                break;
            }
        }
        out.push_str(line);
    }
    out
}

// baseline.go:31 (DiffText). Go diffs `stringutil.SplitLines` of both texts with github.com/peter-evans/patience and
// formats it with `UnifiedDiffTextWithOptions` (3 lines of context). `similar`'s patience algorithm stands in for the
// diff; the output below is that library's format: lines joined with "\n" and no trailing newline, an empty context
// line written without its leading space, and every hunk header with both counts.
pub(crate) fn diff_text(old_name: &str, new_name: &str, expected: &str, actual: &str) -> String {
    let old_lines = tsrs_core::stringutil::split_lines(expected);
    let new_lines = tsrs_core::stringutil::split_lines(actual);
    let diff = similar::TextDiff::configure()
        .algorithm(similar::Algorithm::Patience)
        .diff_slices(&old_lines, &new_lines);
    let mut lines = Vec::new();
    if !old_name.is_empty() {
        lines.push(format!("--- {old_name}"));
    }
    if !new_name.is_empty() {
        lines.push(format!("+++ {new_name}"));
    }
    for group in diff.grouped_ops(3) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        // Go's makeHunks returns no hunks when every line is equal (texts that differ only in line ends).
        if group.iter().all(|op| op.tag() == similar::DiffTag::Equal) {
            continue;
        }
        let old_start = first.old_range().start;
        let old_len = last.old_range().end - old_start;
        let new_start = first.new_range().start;
        let new_len = last.new_range().end - new_start;
        lines.push(format!(
            "@@ -{},{old_len} +{},{new_len} @@",
            if old_len > 0 { old_start + 1 } else { 0 },
            if new_len > 0 { new_start + 1 } else { 0 },
        ));
        for op in &group {
            for change in diff.iter_changes(op) {
                let text = change.value();
                lines.push(match change.tag() {
                    similar::ChangeTag::Equal if text.is_empty() => String::new(),
                    similar::ChangeTag::Equal => format!(" {text}"),
                    similar::ChangeTag::Delete => format!("-{text}"),
                    similar::ChangeTag::Insert => format!("+{text}"),
                });
            }
        }
    }
    lines.join("\n")
}
