// tsrs-only (notes/perf-next-heavy-files.md): checking one heavy declaration file on several checkers.
//
// Stealing moves whole files, so with many checkers the type-check pass cannot end before its costliest file does. In
// Next.js's `packages/next` that file is a checked declaration file: `@modelcontextprotocol/sdk`'s `types.d.ts`
// (249k nodes of inferred Zod types), a fifth of a one-checker check, alone on its checker for the whole pass at 32
// checkers. Its cost is TypeScript's: each `z.ZodObject<{ ... }>` reference relates a fresh type literal to the
// `ZodRawShape` constraint, comparing every Zod schema class in it to `ZodTypeAny` member by member (tsgo takes twice
// as long on it, with the same type and instantiation counts).
//
// So the type-check pass with stealing cuts such a file into contiguous statement ranges ("pieces") of about
// `SPLIT_PART_NODES` nodes, unusually large statements first. The file stays pinned at the front of its owner's queue,
// so the owner starts on it at once and checks pieces from the front. Every other checker first empties its own queue,
// then helps: it takes the next large piece while there are any, then pieces from the back, all but the last one, and
// only then steals whole files. If the owner finishes before another checker runs out of its own files, no other checker
// touches the file. When no piece is left the owner waits for the helpers in flight (each runs one piece and never waits
// on anything, so this cannot deadlock), adds their diagnostics to its collection (`add_piece_diagnostics`) and runs the
// normal per-file step, whose `check_source_file` does the file-level checks (grammar, deferred nodes, module exports)
// and skips the statements. The file's checker for later passes stays the owner.
//
// Why the output is the same: a file's diagnostics are its checker's collection for the file, deduplicated and sorted
// (`DiagnosticsCollection`). Output already does not depend on which checker checks a file or in what order a checker
// visits files (notes/perf-order-independence.md, the `random:<seed>` check): the diagnostics found for a node are a
// function of the program, not of what the checker resolved before. A piece is the same thing at statement
// granularity, a checker visiting some statements of a file without the others. Only declaration files are split:
// they have no function bodies, so no control flow, no unreachable-code or unused-identifier checks, and nothing
// later passes need from the checker that checked them (they are not emitted, and have no declaration diagnostics).
// Default library files are split only when they weigh most of a share (`LIB_MIN_SHARE_PERCENT`, `plan_splits`).
//
// `TSRS_SPLIT_FILES` (read once): unset = on in the stealing pass; `0`/`off`; a comma list of `shadow` (the pieces run
// as usual, then the owner also checks the other checkers' pieces itself and reports the file as one checker finds
// it; it panics if the split would have reported something else, see `shadow_compare`) and `force:<k>`
// (split every checked declaration file with at least two statements into up to k pieces, whatever its size: the
// test mode for the conformance suite and corpora) and `stats` (one line per pass on stderr: files split, pieces,
// pieces another checker ran, large ones among them; `stats:<file>` appends it to the file, for harnesses that keep
// stderr).
// `TSRS_SPLIT_MIN_SHARE=<percent>` sets the share of an average checker's nodes from which a file is split (default
// `MIN_SHARE_PERCENT`; a default library file needs at least `LIB_MIN_SHARE_PERCENT` of the weight whatever it says)
// and `TSRS_SPLIT_PART_NODES=<n>` the target nodes per piece (default `SPLIT_PART_NODES`), for experiments.

use std::ops::Range;
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};

use tsrs_ast::{Diagnostic, Kind, SourceFile, compare_diagnostics, equal_diagnostics};
use tsrs_core::P;

use crate::checkerpool::{Checker, Context};

// A declaration file is split when it has at least `SPLIT_FILE_NODES` nodes and at least `MIN_SHARE_PERCENT`% of an
// average checker's checked nodes. The share is of nodes, not of scheduling weight: the weight also counts text and
// imports, so a generated file with few imports looks small. In next-packages-next at 8 checkers the MCP file above is
// 75% of a share by nodes and 38% by weight, just under the threshold, and was the pass's tail. Splitting a file that
// would not have been the tail costs little, because helpers come only after they ran out of files of their own.
pub const SPLIT_FILE_NODES: u64 = 16_000;
const MIN_SHARE_PERCENT: u64 = 40;
/// The share, by scheduling weight, from which a default library file is split (`plan_splits`): its weight is a fair
/// estimate of its cost, so splitting pays only when the file is most of a checker's work.
pub const LIB_MIN_SHARE_PERCENT: u64 = 80;
const SPLIT_PART_NODES: u64 = 1_000;
// Leave the final piece for the file's owner, which already has the file's types warm.
const SPLIT_PARTS_LEFT: usize = 1;

pub struct SplitConfig {
    pub(crate) enabled: bool,
    pub(crate) shadow: bool,
    pub(crate) force: Option<usize>,
    pub(crate) part_nodes: u64,
    pub(crate) min_share_percent: u64,
    // `stats`: Some(None) prints to stderr, Some(Some(path)) appends to the file.
    #[expect(
        clippy::option_option,
        reason = "Distinguishes disabled statistics, stderr output, and output to a file."
    )]
    stats: Option<Option<String>>,
}

pub fn split_config() -> &'static SplitConfig {
    static CONFIG: OnceLock<SplitConfig> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let mut config = SplitConfig {
            enabled: true,
            shadow: false,
            force: None,
            part_nodes: SPLIT_PART_NODES,
            min_share_percent: MIN_SHARE_PERCENT,
            stats: None,
        };
        if let Ok(value) = std::env::var("TSRS_SPLIT_FILES") {
            for token in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                match token {
                    "0" | "off" => config.enabled = false,
                    "1" | "on" => {}
                    "shadow" => config.shadow = true,
                    "stats" => config.stats = Some(None),
                    _ if token.starts_with("stats:") => {
                        config.stats = Some(Some(token["stats:".len()..].to_string()));
                    }
                    _ => match token.strip_prefix("force:").and_then(|k| k.parse::<usize>().ok()) {
                        Some(k) if k >= 2 => config.force = Some(k),
                        _ => panic!(
                            "TSRS_SPLIT_FILES: unknown value {token:?} (expected 0, off, shadow, stats, stats:<file>, force:<k> with k >= 2)"
                        ),
                    },
                }
            }
        }
        if let Some(nodes) = std::env::var("TSRS_SPLIT_PART_NODES")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&n| n > 0)
        {
            config.part_nodes = nodes;
        }
        if let Some(percent) =
            std::env::var("TSRS_SPLIT_MIN_SHARE").ok().and_then(|v| v.parse::<u64>().ok())
        {
            config.min_share_percent = percent;
        }
        config
    })
}

// Whether every top-level statement of `file` is a declaration. Checking a statement may leave state on the nodes it
// shares with the file's other statements, and for top-level statements that is only the source file node. One such
// state decides a diagnostic by visiting order: `checkGrammarStatementInAmbientContext` reports "Statements are not
// allowed in ambient contexts" on the first executable statement of a block only (`hasReportedStatementInAmbientContext`
// on the block), so two pieces would each report their first one. Only executable statements (blocks, expression
// statements, `if`, loops, `return`, `throw`, `try`, ...) run that check, so a file whose top-level statements are all
// declarations is split, and any other is not. (The other first-visitor guards a declaration's check runs are per
// symbol and either pick the first declaration in source order, such as overload and merged-export checks, or report
// the same diagnostics whichever checker runs them, such as identical type parameters of merged interfaces; the
// collection's deduplication absorbs the latter.)
fn all_declarations(file: P<SourceFile>) -> bool {
    file.statements.nodes().iter().all(|s| {
        matches!(
            s.kind(),
            Kind::InterfaceDeclaration
                | Kind::TypeAliasDeclaration
                | Kind::ClassDeclaration
                | Kind::FunctionDeclaration
                | Kind::VariableStatement
                | Kind::EnumDeclaration
                | Kind::ModuleDeclaration
                | Kind::ImportDeclaration
                | Kind::ImportEqualsDeclaration
                | Kind::ExportDeclaration
                | Kind::ExportAssignment
                | Kind::NamespaceExportDeclaration
        )
    })
}

// Contiguous statement ranges of about `part_nodes` nodes each (by text length, which is available without walking
// subtrees), and how many of them are large (at least 4 times that, because of one long statement). The large ones come
// first, longest first, and the others follow in file order: a large piece started late is the pass's tail. The MCP
// file's four longest pieces take 92, 39, 35 and 30 ms of its 420; the other 40 take 6 ms on average.
pub fn statement_pieces_by_nodes(
    file: P<SourceFile>,
    part_nodes: u64,
) -> (Vec<Range<usize>>, usize) {
    let statements = file.statements.nodes();
    let count = statements.len();
    if count <= SPLIT_PARTS_LEFT || !all_declarations(file) {
        return (Vec::new(), 0);
    }
    let length = file.text().len() as u64;
    let target_parts = ((file.node_count.get() as u64) / part_nodes.max(1)).max(1);
    let step = length / target_parts + 1;
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut order: Vec<(u64, usize)> = Vec::new();
    let mut large = 0;
    let (mut from, mut begin) = (0usize, 0u64);
    for (i, &stmt) in statements.iter().enumerate() {
        let end = u64::from(stmt.end().expect_source("parsed statements have source positions"));
        if end.saturating_sub(begin) < step && i + 1 < count {
            continue;
        }
        let span = end.saturating_sub(begin);
        let multiple = span / (4 * step);
        large += usize::from(multiple > 0);
        order.push((u64::MAX - multiple, ranges.len()));
        ranges.push(from..i + 1);
        from = i + 1;
        begin = end;
    }
    if ranges.len() <= SPLIT_PARTS_LEFT {
        return (Vec::new(), 0);
    }
    order.sort_unstable();
    (order.into_iter().map(|(_, idx)| ranges[idx].clone()).collect(), large)
}

// Contiguous statement ranges of about equal text length, at most `count` of them; none (no split) when there would be
// fewer than two or a top-level statement is not a declaration (`all_declarations`). Used by `force:<k>`.
pub fn statement_pieces(file: P<SourceFile>, count: usize) -> Vec<Range<usize>> {
    let statements = file.statements.nodes();
    let count = count.min(statements.len());
    if count < 2 || !all_declarations(file) {
        return Vec::new();
    }
    let lengths: Vec<u64> =
        statements.iter().map(|s| u64::from(s.loc().len().unwrap_or(0).max(1))).collect();
    let total: u64 = lengths.iter().sum();
    let mut pieces = Vec::with_capacity(count);
    let (mut start, mut sum) = (0, 0u64);
    for (i, &len) in lengths.iter().enumerate() {
        sum += len;
        // Close piece k once the running length reaches k/count of the total, leaving a statement for each piece left.
        let k = pieces.len() as u64 + 1;
        if sum * count as u64 >= total * k
            && statements.len() - (i + 1) >= count - pieces.len() - 1
            && pieces.len() + 1 < count
        {
            pieces.push(start..i + 1);
            start = i + 1;
        }
    }
    pieces.push(start..statements.len());
    if pieces.len() < 2 {
        return Vec::new();
    }
    pieces
}

struct SplitState {
    // The pieces nobody took are `head..end`. The owner takes from `head` upward; helpers too while `head` is a large
    // piece, then from `end` downward, while `end - head > SPLIT_PARTS_LEFT`.
    head: usize,
    end: usize,
    // Helpers currently checking a piece of this file.
    in_flight: usize,
    // Diagnostics and suggestions returned by helper checkers.
    results: Vec<PieceResult>,
}

// One file checked in pieces during one pass.
pub struct SplitFile {
    pub(crate) file: P<SourceFile>,
    pub(crate) owner: usize,
    pieces: Vec<Range<usize>>,
    // How many pieces at the front are large (`statement_pieces_by_nodes`).
    large: usize,
    state: Mutex<SplitState>,
    finished: Condvar,
    shadow: bool,
    // Shadow mode: the diagnostics the owner found in the pieces other checkers ran, when it checked them itself.
    owner_found: Mutex<Vec<P<Diagnostic>>>,
}

struct PieceResult {
    piece: usize,
    by_other: bool,
    diagnostics: Vec<P<Diagnostic>>,
    suggestions: Vec<P<Diagnostic>>,
}

// A piece a helper is checking. Dropping it hands the result to the owner; when the check panicked there is none, but
// the owner must still stop waiting for the piece, so that the panic can reach `run_work_group`.
struct RunningPiece<'a> {
    split: &'a SplitFile,
    result: Option<PieceResult>,
}

impl Drop for RunningPiece<'_> {
    fn drop(&mut self) {
        let mut state = self.split.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.results.extend(self.result.take());
        state.in_flight -= 1;
        if state.in_flight == 0 {
            self.split.finished.notify_all();
        }
    }
}

impl SplitFile {
    pub(crate) fn new(
        file: P<SourceFile>,
        owner: usize,
        pieces: Vec<Range<usize>>,
        large: usize,
        shadow: bool,
    ) -> SplitFile {
        let len = pieces.len();
        SplitFile {
            file,
            owner,
            pieces,
            large,
            state: Mutex::new(SplitState { head: 0, end: len, in_flight: 0, results: Vec::new() }),
            finished: Condvar::new(),
            shadow,
            owner_found: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn is_shadow(&self) -> bool {
        self.shadow
    }

    fn take_owner_piece(&self) -> Option<usize> {
        let mut state = self.state.lock().unwrap();
        if state.head < state.end {
            let k = state.head;
            state.head += 1;
            Some(k)
        } else {
            None
        }
    }

    fn close_unclaimed(&self) {
        let mut state = self.state.lock().unwrap();
        state.head = state.end;
    }

    fn take_helper_piece(&self) -> Option<usize> {
        let mut state = self.state.lock().unwrap();
        if state.end.saturating_sub(state.head) <= SPLIT_PARTS_LEFT {
            return None;
        }
        state.in_flight += 1;
        if state.head < self.large {
            state.head += 1;
            Some(state.head - 1)
        } else {
            state.end -= 1;
            Some(state.end)
        }
    }

    // Called by another checker once its own queue is empty and before it steals files: takes pieces until only the last
    // one, left to the owner, remains or the pass is canceled. Returns how many pieces ran.
    pub(crate) fn help(&self, checker: &mut Checker, ctx: &Context) -> usize {
        let mut helped = 0;
        while !ctx.is_canceled() {
            let Some(k) = self.take_helper_piece() else {
                break;
            };
            let mut running = RunningPiece { split: self, result: None };
            let (diagnostics, suggestions) =
                checker.check_source_file_piece(ctx, self.file, self.pieces[k].clone());
            running.result =
                Some(PieceResult { piece: k, by_other: true, diagnostics, suggestions });
            helped += 1;
        }
        helped
    }

    // The owner's step before the normal per-file callback: takes pieces from the front until none remain, waits for
    // any helpers still in flight, then adds their diagnostics to its collection. In shadow mode the owner checks the
    // helpers' pieces itself too, so the callback reports the file as one checker finds it.
    //
    // Once the context is cancelled the owner checks no more pieces: a checker that saw the cancellation must not
    // check again (Go's pool stops before the next file). It closes unclaimed pieces so helpers stop too, waits for
    // any in-flight helper to unwind, and the pool loop then stops before the file's callback.
    pub(crate) fn run_owner(&self, checker: &mut Checker, ctx: &Context) {
        while let Some(k) = self.take_owner_piece() {
            if ctx.is_canceled() {
                self.close_unclaimed();
                break;
            }
            checker.check_source_file_piece(ctx, self.file, self.pieces[k].clone());
            if ctx.is_canceled() {
                self.close_unclaimed();
                break;
            }
        }
        let state = self.wait_for_helpers();
        if self.shadow && !ctx.is_canceled() {
            let mut by_other: Vec<usize> =
                state.results.iter().filter(|r| r.by_other).map(|r| r.piece).collect();
            drop(state);
            by_other.sort_unstable();
            let before: rustc_hash::FxHashSet<_> =
                checker.file_diagnostics_so_far(self.file).into_iter().collect();
            for k in by_other {
                checker.check_source_file_piece(ctx, self.file, self.pieces[k].clone());
            }
            *self.owner_found.lock().unwrap() = checker
                .file_diagnostics_so_far(self.file)
                .into_iter()
                .filter(|d| !before.contains(d))
                .collect();
            checker.add_piece_diagnostics(self.file, &[], &[]);
            return;
        }
        let diagnostics: Vec<P<Diagnostic>> =
            state.results.iter().flat_map(|r| r.diagnostics.iter().copied()).collect();
        let suggestions: Vec<P<Diagnostic>> =
            state.results.iter().flat_map(|r| r.suggestions.iter().copied()).collect();
        drop(state);
        checker.add_piece_diagnostics(self.file, &diagnostics, &suggestions);
    }

    // Shadow mode, after the callback: `whole` is the owner's collection for the file, every statement checked by the
    // owner. The split check reports the owner's collection without what it found in the other checkers' pieces, plus
    // those checkers' diagnostics. That equals `whole` when (a) every diagnostic another checker found is in `whole` and
    // (b) every diagnostic the owner found in another checker's piece was found by some other checker too.
    pub(crate) fn shadow_compare(&self, whole: &[P<Diagnostic>]) {
        let state = self.wait_for_helpers();
        let others: Vec<P<Diagnostic>> = state
            .results
            .iter()
            .filter(|r| r.by_other)
            .flat_map(|r| r.diagnostics.iter().copied())
            .collect();
        drop(state);
        let contains = |list: &[P<Diagnostic>], d: P<Diagnostic>| {
            list.iter().any(|&e| {
                compare_diagnostics(e, d) == std::cmp::Ordering::Equal && equal_diagnostics(e, d)
            })
        };
        let describe = |d: P<Diagnostic>| {
            format!(
                "TS{} at {:?}: {:?}",
                d.code(),
                d.pos(),
                d.message().map(tsrs_diagnostics::Message::text)
            )
        };
        if let Some(&d) = others.iter().find(|&&d| !contains(whole, d)) {
            panic!(
                "TSRS_SPLIT_FILES=shadow: {} in {} pieces: another checker reports {}, which the unsplit check does not",
                self.file.file_name(),
                self.pieces.len(),
                describe(d)
            );
        }
        if let Some(&d) = self.owner_found.lock().unwrap().iter().find(|&&d| !contains(&others, d))
        {
            panic!(
                "TSRS_SPLIT_FILES=shadow: {} in {} pieces: the unsplit check reports {}, which the checker of its piece does not",
                self.file.file_name(),
                self.pieces.len(),
                describe(d)
            );
        }
    }

    pub(crate) fn report_stats(files: &[SplitFile]) {
        let Some(target) = &split_config().stats else {
            return;
        };
        if files.is_empty() {
            return;
        }
        let [pieces, by_other, large, large_by_other] = files
            .iter()
            .map(SplitFile::piece_counts)
            .fold([0; 4], |sum, counts| std::array::from_fn(|i| sum[i] + counts[i]));
        let line = format!(
            "split check: {} files, {pieces} pieces, {by_other} run by another checker, {large_by_other} of {large} large ones\n",
            files.len()
        );
        match target {
            None => eprint!("{line}"),
            Some(path) => {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .expect("TSRS_SPLIT_FILES=stats:<file>");
                file.write_all(line.as_bytes()).expect("TSRS_SPLIT_FILES=stats:<file>");
            }
        }
    }

    // After the pass: pieces, pieces another checker ran, and the large ones among each.
    fn piece_counts(&self) -> [usize; 4] {
        let state = self.state.lock().unwrap();
        let by_other = state.results.iter().filter(|r| r.by_other);
        let large_by_other = by_other.clone().filter(|r| r.piece < self.large).count();
        [self.pieces.len(), by_other.count(), self.large, large_by_other]
    }

    fn wait_for_helpers(&self) -> std::sync::MutexGuard<'_, SplitState> {
        let mut state = self.state.lock().unwrap();
        while state.in_flight > 0 {
            state = self.finished.wait(state).unwrap();
        }
        state
    }
}
