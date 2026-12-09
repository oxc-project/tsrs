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
    // tsrs-only (testdata/known-differences.txt): a difference from the reference that the list names and explains.
    Known,
    // tsrs-only: a baseline the list says must differ, which now matches the reference; the entry is out of date.
    Stale,
}

impl Class {
    pub(crate) const ALL: [Class; 8] = [
        Class::Pass,
        Class::Codes,
        Class::Fail,
        Class::Crash,
        Class::Timeout,
        Class::Skip,
        Class::Known,
        Class::Stale,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Class::Pass => "pass",
            Class::Codes => "codes",
            Class::Fail => "fail",
            Class::Crash => "crash",
            Class::Timeout => "timeout",
            Class::Skip => "skip",
            Class::Known => "known",
            Class::Stale => "stale",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Class> {
        Class::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

// writeComparison: the baseline passes when the generated content equals the reference's bytes (a missing reference
// reads as NoContent), except that a reference file that exists must not be matched by NoContent. Go compares the
// file's raw bytes, so a reference that isn't valid UTF-8 never matches tsrs's output, which always is.
pub(crate) fn baseline_matches(expected: Option<&[u8]>, actual: &str) -> bool {
    let found_expected = expected.is_some();
    let expected = expected.unwrap_or(NO_CONTENT.as_bytes());
    expected == actual.as_bytes() && !(actual == NO_CONTENT && found_expected)
}

// A reference baseline as text, for diffs and summaries only: invalid UTF-8 shows as U+FFFD.
pub fn reference_text(bytes: &[u8]) -> String {
    tsrs_core::utf8::from_utf8_lossy(bytes).into_owned()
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

pub fn classify(expected: Option<&[u8]>, actual: &str) -> Class {
    if baseline_matches(expected, actual) {
        return Class::Pass;
    }
    if diagnostic_keys(&expected.map_or_else(|| NO_CONTENT.to_string(), reference_text))
        == diagnostic_keys(actual)
    {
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

// first_difference for a reference read as bytes. Two differences read the same as text: a reference file that exists
// where the output is NoContent (`baseline_matches`), and a reference that differs only in bytes that aren't valid
// UTF-8, which reads the same as the output once decoded.
pub fn first_byte_difference(reference: Option<&[u8]>, actual: &str) -> String {
    let expected = reference.map(reference_text);
    if expected.as_deref() == Some(actual) {
        let invalid = reference.is_some_and(|bytes| std::str::from_utf8(bytes).is_err());
        return if invalid { INVALID_UTF8_DIFFERENCE } else { NO_CONTENT_DIFFERENCE }.to_string();
    }
    first_difference(expected.as_deref(), actual)
}

pub const INVALID_UTF8_DIFFERENCE: &str =
    "the reference has bytes that aren't valid UTF-8 where the output has U+FFFD";

pub const NO_CONTENT_DIFFERENCE: &str = "the output is <no content> but the reference file exists";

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

// baseline.go:31 (DiffText). Go diffs `stringutil.SplitLines` of both texts with github.com/peter-evans/patience
// (v0.3.0, the version tsc/go.mod pins) and formats the result with its `UnifiedDiffTextWithOptions` (3 lines of
// context before and after a change). `patience_diff`, `make_hunks` and the formatting below follow that library, so
// the hunks are Go's: the patience algorithm anchors on the lines that are unique in both texts, and a gap with no
// such anchor and no common first or last line is all deletions, then all insertions.
pub fn diff_text(old_name: &str, new_name: &str, expected: &str, actual: &str) -> String {
    let old_lines = tsrs_core::stringutil::split_lines(expected);
    let new_lines = tsrs_core::stringutil::split_lines(actual);
    let mut diffs = Vec::new();
    patience_diff(&old_lines, &new_lines, &mut diffs);
    let mut lines = Vec::new();
    if !old_name.is_empty() {
        lines.push(format!("--- {old_name}"));
    }
    if !new_name.is_empty() {
        lines.push(format!("+++ {new_name}"));
    }
    for hunk in make_hunks(&diffs, 3, 3) {
        lines.push(format!(
            "@@ -{},{} +{},{} @@",
            hunk.src_start, hunk.src_lines, hunk.dst_start, hunk.dst_lines
        ));
        for line in &hunk.diffs {
            lines.push(match line.kind {
                DiffKind::Equal if line.text.is_empty() => String::new(),
                DiffKind::Equal => format!(" {}", line.text),
                DiffKind::Delete => format!("-{}", line.text),
                DiffKind::Insert => format!("+{}", line.text),
            });
        }
    }
    lines.join("\n")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffKind {
    Delete,
    Insert,
    Equal,
}

#[derive(Clone, Copy)]
struct DiffLine<'a> {
    text: &'a str,
    kind: DiffKind,
}

fn push_lines<'a>(out: &mut Vec<DiffLine<'a>>, lines: &[&'a str], kind: DiffKind) {
    out.extend(lines.iter().map(|&text| DiffLine { text, kind }));
}

// patience.Diff: the common first lines, then the common last lines, are equal; otherwise the lines that occur once in
// each text are matched by their longest common subsequence and the gaps between them are diffed the same way.
// Without such a match everything is deleted, then inserted.
fn patience_diff<'a>(a: &[&'a str], b: &[&'a str], out: &mut Vec<DiffLine<'a>>) {
    if a.is_empty() || b.is_empty() {
        push_lines(out, a, DiffKind::Delete);
        push_lines(out, b, DiffKind::Insert);
        return;
    }
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    if head > 0 {
        push_lines(out, &a[..head], DiffKind::Equal);
        patience_diff(&a[head..], &b[head..], out);
        return;
    }
    let tail = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    if tail > 0 {
        patience_diff(&a[..a.len() - tail], &b[..b.len() - tail], out);
        push_lines(out, &a[a.len() - tail..], DiffKind::Equal);
        return;
    }
    let (unique_a, indices_a) = unique_lines(a);
    let (unique_b, indices_b) = unique_lines(b);
    let anchors = longest_common_subsequence(&unique_a, &unique_b);
    if anchors.is_empty() {
        push_lines(out, a, DiffKind::Delete);
        push_lines(out, b, DiffKind::Insert);
        return;
    }
    let (mut gap_a, mut gap_b) = (0, 0);
    for (x, y) in anchors {
        let (i, j) = (indices_a[x], indices_b[y]);
        patience_diff(&a[gap_a..i], &b[gap_b..j], out);
        out.push(DiffLine { text: a[i], kind: DiffKind::Equal });
        (gap_a, gap_b) = (i + 1, j + 1);
    }
    patience_diff(&a[gap_a..], &b[gap_b..], out);
}

// patience.uniqueElements: the lines that occur once, in order, with their indices.
fn unique_lines<'a>(lines: &[&'a str]) -> (Vec<&'a str>, Vec<usize>) {
    let mut counts: rustc_hash::FxHashMap<&str, usize> = rustc_hash::FxHashMap::default();
    for &line in lines {
        *counts.entry(line).or_default() += 1;
    }
    lines
        .iter()
        .enumerate()
        .filter(|&(_, line)| counts[line] == 1)
        .map(|(i, &line)| (line, i))
        .unzip()
}

// patience.LCS: index pairs of a longest common subsequence, from the usual length table, walked back from the end;
// on a tie between dropping a line of `a` or of `b`, a line of `b` is dropped.
fn longest_common_subsequence(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let width = b.len() + 1;
    let mut table = vec![0u32; (a.len() + 1) * width];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            table[i * width + j] = if a[i - 1] == b[j - 1] {
                table[(i - 1) * width + j - 1] + 1
            } else {
                table[(i - 1) * width + j].max(table[i * width + j - 1])
            };
        }
    }
    let (mut i, mut j) = (a.len(), b.len());
    let mut pairs = Vec::with_capacity(table[i * width + j] as usize);
    while i > 0 && j > 0 {
        if a[i - 1] == b[j - 1] {
            pairs.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else if table[(i - 1) * width + j] > table[i * width + j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    pairs.reverse();
    pairs
}

// patience.Hunk: a hunk of the diff, with its 1-based first line and line count in each text (a start stays 0 when the
// hunk has no line of that text).
#[derive(Default)]
struct Hunk<'a> {
    diffs: Vec<DiffLine<'a>>,
    src_start: usize,
    src_lines: usize,
    dst_start: usize,
    dst_lines: usize,
}

// patience.makeHunks: the diff in blocks of equal and of changed lines; a changed block joins the current hunk, and an
// equal block joins it whole if it is at most `pre + post` lines (`post` for the last block), else its first `post`
// lines end the hunk and its last `pre` lines start the next one. No hunks when nothing changed.
fn make_hunks<'a>(diffs: &[DiffLine<'a>], pre: usize, post: usize) -> Vec<Hunk<'a>> {
    fn update<'a>(hunks: &mut Vec<Hunk<'a>>, block: Hunk<'a>, last: bool, pre: usize, post: usize) {
        let len = block.diffs.len();
        if block.diffs[0].kind != DiffKind::Equal {
            match hunks.last_mut() {
                Some(hunk) => {
                    hunk.diffs.extend(block.diffs);
                    hunk.src_lines += block.src_lines;
                    hunk.dst_lines += block.dst_lines;
                }
                None => hunks.push(block),
            }
            return;
        }
        let tail_hunk = |context: usize| Hunk {
            diffs: block.diffs[len - context..].to_vec(),
            src_start: len - context + block.src_start,
            src_lines: context,
            dst_start: len - context + block.dst_start,
            dst_lines: context,
        };
        let Some(current) = hunks.len().checked_sub(1) else {
            hunks.push(tail_hunk(pre.min(len)));
            return;
        };
        let max_non_context = if last { post } else { pre + post };
        let hunk = &mut hunks[current];
        if len <= max_non_context {
            hunk.diffs.extend_from_slice(&block.diffs);
            hunk.src_lines += len;
            hunk.dst_lines += len;
        } else {
            hunk.diffs.extend_from_slice(&block.diffs[..post]);
            hunk.src_lines += post;
            hunk.dst_lines += post;
            if !last {
                let next = tail_hunk(pre);
                hunks.push(next);
            }
        }
        let hunk = &mut hunks[current];
        if hunk.src_start == 0 {
            hunk.src_start = block.src_start;
        }
        if hunk.dst_start == 0 {
            hunk.dst_start = block.dst_start;
        }
    }

    let mut hunks = Vec::new();
    if diffs.is_empty() {
        return hunks;
    }
    let mut block = Hunk::default();
    let mut modified_lines = 0;
    let (mut src_line, mut dst_line) = (0, 0);
    for &line in diffs {
        if block.diffs.is_empty()
            || block.diffs[0].kind == line.kind
            || (block.diffs[0].kind != DiffKind::Equal && line.kind != DiffKind::Equal)
        {
            block.diffs.push(line);
        } else {
            update(&mut hunks, std::mem::take(&mut block), false, pre, post);
            block.diffs.push(line);
        }
        match line.kind {
            DiffKind::Delete => {
                src_line += 1;
                block.src_lines += 1;
                modified_lines += 1;
            }
            DiffKind::Insert => {
                dst_line += 1;
                block.dst_lines += 1;
                modified_lines += 1;
            }
            DiffKind::Equal => {
                src_line += 1;
                dst_line += 1;
                block.src_lines += 1;
                block.dst_lines += 1;
            }
        }
        if block.src_start == 0 && line.kind != DiffKind::Insert {
            block.src_start = src_line;
        }
        if block.dst_start == 0 && line.kind != DiffKind::Delete {
            block.dst_start = dst_line;
        }
    }
    update(&mut hunks, block, true, pre, post);
    if modified_lines == 0 {
        hunks.clear();
    }
    hunks
}
