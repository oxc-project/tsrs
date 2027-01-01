//! The `keyof` memo of Go-compatible history (`TSRS_KEYOF_MEMO`, on by default; docs/DEBUGGING.md,
//! notes/perf-exact-keyof-memo.md). `--fast` has its own, looser memo (`index_type_memo`).
//!
//! `keyof` of a mapped type with an `as` clause instantiates the name type for every key, and `keyof` of a union visits
//! every constituent. TypeScript caches neither, so an intersection of remapped types distributed over a union of
//! entities (`MikroORM`'s `RequiredEntityData`) asks the same questions thousands of times.
//!
//! The memo may not change what tsgo prints, so a hit has to do what the computation would have done. A computation is
//! trusted once two complete runs had the same result and counted the same number of instantiations, and the second
//! - created no type, symbol or signature, added no diagnostic, reported no TS2590 and reset no members;
//! - took no impure union reduction, did no control flow analysis, checked no expression and read no transient state
//!   (the flow memo's taint frame around it);
//! - started and ended with no member table under construction, and resolved no members itself;
//! - pushed nothing on the type resolution stack and found no cycle on it, so what is being resolved around a later
//!   request cannot matter;
//! - left the caches of the active mappers alone, and instantiated with at most `MAX_MAPPERS` escaped mappers, none of
//!   which was active around it. The entry keeps them, and a hit needs all of them inactive too: an instantiation found
//!   in the cache of a caller's active mapper is not counted. A mapper that did not escape was made by the run itself,
//!   because one made by a caller is reachable only from the caller's locals;
//! - left no variance reliability flag, which a hit would have to add for a caller that measures variances.
//!
//! Such a run read only finished state and caches that grow, so the next one repeats it. When a cached value is replaced
//! after all (`forget_answers`), every entry is dropped and the runs in progress are not trusted. A hit adds the run's
//! instantiations to both counters. It is taken only where the run could not have reached a limit: at most as deep in
//! the instantiation stack as the stored run (limit 100), and with a count that stays below 5,000,000.
//!
//! `TSRS_KEYOF_MEMO=shadow` also computes every hit and panics unless the run has the stored result and count and meets
//! every condition above; it prints the number of hits on stderr at exit.

use crate::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyofMemoMode {
    Off,
    On,
    Shadow,
}

fn keyof_memo_mode() -> KeyofMemoMode {
    static MODE: OnceLock<KeyofMemoMode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("TSRS_KEYOF_MEMO").as_deref() {
        Ok("0" | "off") => KeyofMemoMode::Off,
        Ok("shadow") => KeyofMemoMode::Shadow,
        _ => KeyofMemoMode::On,
    })
}

/// Runs that instantiate with more escaped mappers than this are not stored.
const MAX_MAPPERS: usize = 8;

static SHADOW_HITS: AtomicU64 = AtomicU64::new(0);

struct Entry<'db, 'cx> {
    result: P<'cx, Type<'db, 'cx>>,
    instantiations: u32,
    epoch: u32,
    /// The depth of the instantiation stack around the run.
    depth: u32,
    /// Set once a second run confirmed the first: the escaped mappers it instantiated with.
    mappers: Option<Box<[P<'cx, TypeMapper<'db, 'cx>>]>>,
}

/// What a run changes in the checker, apart from its instantiations.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Effects {
    created: u32,
    diagnostics: u32,
    too_complex: u32,
    members_reset: u32,
    members_resolved: u32,
    impure: u32,
    cycles: u32,
    expression_checks: u32,
    outside_uses: u32,
}

pub struct KeyofMemo<'db, 'cx> {
    mode: KeyofMemoMode,
    entries: FxHashMap<u64, Entry<'db, 'cx>>,
    /// Counts what depends on the callers or changes their state (wrapping): entries pushed on the type resolution
    /// stack, active mapper caches cleared, escaped mappers past `MAX_MAPPERS`, and cached values replaced (`forget`).
    pub(crate) outside_uses: u32,
    /// Whether a run that may be stored is in progress.
    pub(crate) recording: bool,
    /// The escaped mappers used by the runs in progress; the innermost run's start at `run_start`.
    used_mappers: Vec<P<'cx, TypeMapper<'db, 'cx>>>,
    run_start: usize,
}

impl Default for KeyofMemo<'_, '_> {
    fn default() -> Self {
        KeyofMemo {
            mode: keyof_memo_mode(),
            entries: FxHashMap::default(),
            outside_uses: 0,
            recording: false,
            used_mappers: Vec::new(),
            run_start: 0,
        }
    }
}

impl<'db: 'cx, 'cx> KeyofMemo<'db, 'cx> {
    /// Drops every entry and keeps the runs in progress from being trusted: a cached value they may have read was replaced.
    pub(crate) fn forget(&mut self) {
        self.entries.clear();
        self.outside_uses = self.outside_uses.wrapping_add(1);
    }

    /// Notes that the runs in progress instantiate with `m`.
    #[inline(never)]
    pub(crate) fn record_mapper(&mut self, m: P<'cx, TypeMapper<'db, 'cx>>) {
        if !m.outlives_creator() || self.used_mappers[self.run_start..].contains(&m) {
            return;
        }
        if self.used_mappers.len() - self.run_start == MAX_MAPPERS {
            self.outside_uses = self.outside_uses.wrapping_add(1);
        } else {
            self.used_mappers.push(m);
        }
    }
}

struct Run<'db, 'cx> {
    result: P<'cx, Type<'db, 'cx>>,
    instantiations: u32,
    /// The escaped mappers it instantiated with, if it meets the conditions in the module comment.
    mappers: Option<Box<[P<'cx, TypeMapper<'db, 'cx>>]>>,
}

impl<'db: 'cx, 'cx> Checker<'db, 'cx> {
    fn keyof_memo_effects(&self) -> Effects {
        Effects {
            created: self
                .type_count
                .wrapping_add(self.symbol_count)
                .wrapping_add(self.signature_count),
            diagnostics: self.diagnostic_adds,
            too_complex: self.too_complex_reports,
            members_reset: self.members_reset_epoch,
            members_resolved: self.members_resolving_gen,
            impure: self.union_front_cache.impure,
            cycles: self.resolution_cycles,
            expression_checks: self.expression_checks,
            outside_uses: self.keyof_memo.outside_uses,
        }
    }

    /// `compute(self)`, which is `keyof t` with `index_flags`, through the memo.
    pub(crate) fn keyof_memoized(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        index_flags: IndexFlags,
        compute: impl FnOnce(&mut Self) -> P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.keyof_memo.mode == KeyofMemoMode::Off
            || self.member_tables_resolving != 0
            || !self.skip_direct_inference_nodes.is_empty()
        {
            return compute(self);
        }
        let key = (u64::from(t.id.0) << 4) | u64::from(index_flags.bits());
        let depth = self.instantiation_stack.len() as u32;
        let epoch = self.members_reset_epoch;
        let previous = self.keyof_memo.entries.get(&key).filter(|e| e.epoch == epoch);
        if let Some(entry) = previous
            && let Some(mappers) = &entry.mappers
            && depth <= entry.depth
            && self.instantiation_count.saturating_add(entry.instantiations) < 5_000_000
            && !self.active_mappers.iter().any(|m| mappers.contains(m))
        {
            let (result, instantiations) = (entry.result, entry.instantiations);
            if self.keyof_memo.mode == KeyofMemoMode::Shadow {
                return self.keyof_memo_shadow(t, result, instantiations, compute);
            }
            if self.keyof_memo.recording {
                for m in mappers.clone() {
                    self.keyof_memo.record_mapper(m);
                }
            }
            self.instantiation_count += instantiations;
            self.total_instantiation_count += instantiations;
            self.flow_memo.add_flags(crate::flowmemo::FLAG_EFFECTS);
            return result;
        }
        if self.has_unfinished_members() {
            return compute(self);
        }
        let first = previous.map(|e| (e.result, e.instantiations));
        let entry = if let Some((result, instantiations)) = first {
            let run = self.keyof_memo_run(compute);
            let confirmed = run.result == result && run.instantiations == instantiations;
            Entry {
                result: run.result,
                instantiations: run.instantiations,
                epoch,
                depth,
                mappers: run.mappers.filter(|_| confirmed),
            }
        } else {
            let total_before = self.total_instantiation_count;
            let result = compute(self);
            let instantiations = self.total_instantiation_count.wrapping_sub(total_before);
            Entry { result, instantiations, epoch, depth, mappers: None }
        };
        let result = entry.result;
        if !self.has_unfinished_members()
            && result != self.error_type
            && self.members_reset_epoch == epoch
        {
            self.keyof_memo.entries.insert(key, entry);
        }
        result
    }

    fn keyof_memo_run(
        &mut self,
        compute: impl FnOnce(&mut Self) -> P<'cx, Type<'db, 'cx>>,
    ) -> Run<'db, 'cx> {
        let count_before = self.instantiation_count;
        let total_before = self.total_instantiation_count;
        let reliability_before =
            std::mem::replace(&mut self.reliability_flags, RelationComparisonResult::None);
        let run_start = self.keyof_memo.used_mappers.len();
        let outer_start = std::mem::replace(&mut self.keyof_memo.run_start, run_start);
        let outer_recording = std::mem::replace(&mut self.keyof_memo.recording, true);
        let before = self.keyof_memo_effects();
        let frame = self.flow_frame_begin();
        let result = compute(self);
        let flowed = self.flow_memo.source_now() != frame.start;
        let (taint, height, flags) = self.flow_memo.end_transparent(frame);
        let instantiations = self.total_instantiation_count.wrapping_sub(total_before);
        let used = self.keyof_memo.used_mappers.split_off(run_start);
        let repeatable = self.keyof_memo_effects() == before
            && self.instantiation_count == count_before.wrapping_add(instantiations)
            && self.reliability_flags == RelationComparisonResult::None
            && !flowed
            && taint.is_pure()
            && height == 0
            && flags & !crate::flowmemo::FLAG_EFFECTS == 0
            && !self.active_mappers.iter().any(|m| used.contains(m));
        self.reliability_flags |= reliability_before;
        self.keyof_memo.run_start = outer_start;
        self.keyof_memo.recording = outer_recording;
        if outer_recording {
            for &m in &used {
                self.keyof_memo.record_mapper(m);
            }
        }
        Run { result, instantiations, mappers: repeatable.then(|| used.into_boxed_slice()) }
    }

    /// Shadow mode: computes a hit for real and panics unless the run is the one the entry stands for.
    #[cold]
    fn keyof_memo_shadow(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        result: P<'cx, Type<'db, 'cx>>,
        instantiations: u32,
        compute: impl FnOnce(&mut Self) -> P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        // Relaxed: a statistic, read after the checkers are done.
        SHADOW_HITS.fetch_add(1, Ordering::Relaxed);
        let before = self.keyof_memo_effects();
        let run = self.keyof_memo_run(compute);
        let after = self.keyof_memo_effects();
        assert!(
            run.mappers.is_some() && run.result == result && run.instantiations == instantiations,
            "TSRS_KEYOF_MEMO=shadow: keyof type {}: stored type {} with {instantiations} instantiations, computed type {} with {}, repeatable {} ({before:?} -> {after:?})",
            t.id.0,
            result.id.0,
            run.result.id.0,
            run.instantiations,
            run.mappers.is_some(),
        );
        run.result
    }

    /// Prints the number of checked hits in shadow mode (call at exit).
    pub fn keyof_memo_finish() {
        if keyof_memo_mode() == KeyofMemoMode::Shadow {
            // Relaxed: see `keyof_memo_shadow`.
            eprintln!(
                "tsrs: keyof memo shadow: {} hits computed again",
                SHADOW_HITS.load(Ordering::Relaxed)
            );
        }
    }
}
