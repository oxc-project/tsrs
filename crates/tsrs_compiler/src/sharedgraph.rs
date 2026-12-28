//! tsrs-only: a type graph shared between the checker threads of the type-check pass (notes/spike-shared-graph.md).
//!
//! One seed checker checks a sample of the program's files on a thread of its own; its region is then frozen
//! (`tsrs_core::sharedgraph::freeze`) and every checker of the pool becomes a fork of it (`Checker::fork`): a fork reads
//! the seed's types, symbols and links and keeps what it would write into them in its own overlay. With `--maxMemory`,
//! a checker the pass retires is replaced by a fresh fork, which starts with the seed's graph instead of rebuilding it,
//! and the pool does not wait for the seed: its checkers start as plain checkers and are retired for forks at their
//! first file boundary after the freeze.
//!
//! Built with `--features tsrs_core/shared-graph`, on with `TSRS_SHARED_GRAPH=1`. `TSRS_SHARED_GRAPH_SEED_PERCENT` sets the
//! seed's share of the estimated checking work, in percent (default 5 with `--maxMemory`, 1 without;
//! notes/spike-shared-graph.md 10.2).

use crate::checkerpool::PooledChecker;
use std::sync::{Mutex, OnceLock};

use tsrs_ast::SourceFile;
use tsrs_core::P;

use crate::program::Program;

/// Whether the shared graph is on (`TSRS_SHARED_GRAPH=1` in a build with the feature).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("TSRS_SHARED_GRAPH").as_deref() {
        Ok("1" | "on") if tsrs_core::sharedgraph::COMPILED_IN => true,
        Ok("1" | "on") => {
            eprintln!("tsrs: TSRS_SHARED_GRAPH=1 needs a build with --features tsrs_core/shared-graph; running without it");
            false
        }
        _ => false,
    })
}

// The seed's share of the estimated checking work (the files' weights), in parts per million ("2.5" percent ->
// 25000). Under `--maxMemory` the pool does not wait for the seed, so a larger one costs no serial time: 5% measured
// best there (-1.4% instructions, -3% wall against 1% on the 38k-file codebase; 10% and 20% lost both). Without a
// target every checker waits for the seed, whose time grows with its size, so the default stays at the first round's 1%.
fn seed_ppm(recycle: bool) -> u64 {
    let default = if recycle { 5.0 } else { 1.0 };
    let percent: f64 = std::env::var("TSRS_SHARED_GRAPH_SEED_PERCENT")
        .ok()
        .and_then(|v| v.trim().trim_end_matches('%').parse().ok())
        .unwrap_or(default);
    (percent * 10_000.0).round().clamp(0.0, 1_000_000.0) as u64
}

/// The seed files, as positions in `files`, in program order: the lighter half of the checked files, evenly spaced up
/// to `ppm` (parts per million) of the checked weight. Never a declaration file, and never a file that may be freed
/// once it is checked (one with a region of its own, `fileregions`), since a frozen object must not point into a freed
/// tree.
pub fn seed_positions<'db>(
    program: &Program<'db>,
    files: &[P<'db, SourceFile<'db>>],
    weight: &dyn Fn(u32) -> u64,
    ppm: u64,
) -> Vec<u32> {
    let eligible = |i: usize| {
        let f = files[i];
        !f.is_declaration_file()
            && !f.is_check_leaf()
            && !crate::fileregions::is_candidate(program, f)
            && !program.skip_type_checking(f, false)
            && weight(i as u32) > 0
    };
    let total: u64 = (0..files.len()).map(|i| weight(i as u32)).sum();
    let budget = (total as u128 * ppm as u128 / 1_000_000) as u64;
    let mut candidates: Vec<usize> = (0..files.len()).filter(|&i| eligible(i)).collect();
    if candidates.is_empty() || budget == 0 {
        return Vec::new();
    }
    // The lighter half, back in program order.
    candidates.sort_by_key(|&i| (weight(i as u32), i));
    candidates.truncate(candidates.len().div_ceil(2));
    candidates.sort_unstable();
    let light: u64 = candidates.iter().map(|&i| weight(i as u32)).sum();
    let step = (light / budget.max(1)).max(1) as usize;
    let mut out = Vec::new();
    out.extend(candidates.iter().step_by(step).scan(0, |sum, &i| {
        if *sum >= budget {
            return None;
        }
        *sum += weight(i as u32);
        Some(i as u32)
    }));
    out
}

/// Makes the checker's overlay the current thread's (`tsrs_core::sharedgraph::enter_overlay`), with the shared graph on.
#[inline]
pub fn enter_checker(
    c: &crate::checkerpool::Checker<'_, '_>,
) -> Option<tsrs_core::sharedgraph::OverlayScope> {
    enabled().then(|| tsrs_core::sharedgraph::enter_overlay(&c.overlay))
}

/// A seed belongs to one program and never crosses a pool boundary.
pub struct Seed<'db> {
    initial_type_count: u32,
    base: OnceLock<Mutex<PooledChecker<'db, 'db>>>,
}
impl<'db> Seed<'db> {
    pub(crate) fn new(initial_type_count: u32) -> Self {
        Self { initial_type_count, base: OnceLock::new() }
    }
    pub(crate) fn run(
        &self,
        program: &Program<'db>,
        weights: &[i64],
        recycle: bool,
        check: impl FnOnce(),
    ) {
        if self.base.get().is_some() {
            return check();
        }
        std::thread::scope(|scope| {
            let handle = std::thread::Builder::new()
                .name("checker-seed".into())
                .stack_size(crate::checkerpool::CHECKER_STACK_SIZE)
                .spawn_scoped(scope, || {
                    self.base.get_or_init(|| {
                        let start =
                            tsrs_core::phases::Timer::new(program.options().diagnostics_enabled());
                        let files = &program.files;
                        let positions = seed_positions(
                            program,
                            files,
                            &|i: u32| weights.get(i as usize).copied().unwrap_or(0).max(0) as u64,
                            seed_ppm(recycle),
                        );
                        tsrs_ast::use_id_blocks();
                        tsrs_core::sharedgraph::set_seed_thread(true);
                        // Everything the seed checker allocates goes to this region, which is frozen afterwards. Not a scratch scope:
                        // what would escape one (lazily filled data of shared objects) must be frozen too, or the forks would share
                        // it unprotected.
                        let region = tsrs_core::arena::Region::new_scratch(32 << 20);
                        let scope = region.enter();
                        let mut c = tsrs_checker::new_checker(program.db, program.checker_host());
                        c.seed_mode = true;
                        let _overlay = tsrs_core::sharedgraph::enter_overlay(&c.overlay);
                        let ctx = tsrs_checker::Context::background();
                        for &i in &positions {
                            let _ = c.get_diagnostics_exported(&ctx, files[i as usize]);
                        }
                        c.seed_mode = false;
                        drop(scope);
                        if debug_regions() {
                            let chunks: Vec<String> = region
                                .chunks()
                                .iter()
                                .map(|&(s, n)| format!("{s:x}+{n:x}"))
                                .collect();
                            eprintln!("dbg-seed chunks={}", chunks.join(","));
                        }

                        let seed = c.freeze_seed();
                        start.record("Checkers: seed");
                        Mutex::new(PooledChecker::new(seed))
                    });
                })
                .expect("failed to spawn the seed checker thread");
            if recycle {
                check();
                handle.join().unwrap_or_else(|err| std::panic::resume_unwind(err));
            } else {
                handle.join().unwrap_or_else(|err| std::panic::resume_unwind(err));
                check();
            }
        });
    }
    pub(crate) fn ready(&self) -> bool {
        self.base.get().is_some()
    }
    pub(crate) fn fork_into(&self, slot: &mut PooledChecker<'db, 'db>) {
        if !slot.is_fork && slot.type_count == self.initial_type_count {
            *slot = PooledChecker::new(self.fork().expect("the checker seed is ready"));
        }
    }
    pub(crate) fn fork(&self) -> Option<Box<crate::checkerpool::Checker<'db, 'db>>> {
        self.base.get().map(|base| tsrs_checker::Checker::fork(&mut base.lock().unwrap()))
    }
}
/// Debugging: `TSRS_DEBUG_REGIONS=1` logs the seed's chunks and every retired checker region's chunks, and retires
/// those regions for good (pages given back, addresses never reused), so that a stale pointer into a retired checker
/// faults at an address that names its region (notes/spike-shared-graph.md section 10.1).
pub fn debug_regions() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| std::env::var_os("TSRS_DEBUG_REGIONS").is_some())
}
