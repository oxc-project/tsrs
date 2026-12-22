# Include-glob directory reads: a read concurrency the walk measures for itself

Measured 2026-12-22 at `514f4ae3` on an Apple M4 (10 cores: 4 performance, 6 efficiency; 16 GB), release builds,
warm file cache.

## Question

next-root's `Config time` was 0.125 s of a 0.32 s run: its include globs (`test/**/*.test.ts` and others) walk
11.5k directories. The listing prefetch (notes/speed-frontend.md, #141, #156) already reads the listings in
parallel. Where does the time go, and can it go faster without a number tied to the machine?

## Findings

- A samply profile of the config phase: 84% of its samples are the kernel's `open()` of a directory
  (`opendir` in `get_accessible_entries`). Matching is ~2%. Only ~1.5 threads are on a CPU on average: the other
  readers sleep in the kernel.
- A standalone microbenchmark over the same 11,462 directories (open, read the listing, close):

  | readers | 1 | 2 | 3 | 4 | 5 | 6 | 8 | 10 |
  | --- | --: | --: | --: | --: | --: | --: | --: | --: |
  | ms | 158 | 98 | 76 | **64** | 91 | 100 | 104 | 119 |

  Shuffling the order (no siblings opened together), `O_EVTONLY`, and copying the tree out of `~/Desktop` change
  nothing; `openat` relative to the parent is no better, as notes/perf-dev-loop.md already found for files (there,
  file `open` "does not scale past ~4 threads" on an 18-core Mac, best at 6). `stat` of the same paths is ~1 us each
  against ~10 us per `open`. Clamped to the efficiency cores (`taskpolicy -c background`) the reads scale with the
  readers instead. A plausible reading, not verified in the kernel: a read on a slow core holds a lock the readers on
  the fast cores then wait for. Opening source files has the same shape (3.9k files: 20 ms with 4 threads, 41 ms with
  10), and directory opens and file opens do not overlap with each other (run together: 163 ms against 160 ms one
  after the other), while CPU work does overlap with the walk.
- Linux contends too, at another point: notes/perf-front-end-fixed-costs.md found `opendir`/`closedir` in this
  prefetch taking a kernel spinlock (the file table) with 64 threads. The best number of readers depends on the
  kernel, the machine and its load; this note measures only the M4.

## Change

`vfsmatch::prefetch_listings` runs one reader loop per pool thread over a shared queue instead of one rayon task
per directory; together the readers stand in for Go's `core.WorkGroup`, whose semaphore bounds the directories in
flight (prefetch.go, workgroup.go). A reader starts a read only while fewer than the limit are running. The limit
(`vfsmatch/readlimit.rs`) is measured, not configured:

- after every 256 reads (`WINDOW_READS`: enough that directory sizes average out, few enough that a walk of a few
  thousand directories settles) the read rate at the current limit is computed; the first window opens with the
  first finished read, so thread start-up is not measured;
- the limit doubles while the rate improves by more than 3%; if doubling from the start did not help, it halves
  while that improves; then the unmeasured neighbours of the best limit are tried until neither is better (a larger
  limit must beat a smaller one by 3%, so a flat curve keeps the fewest readers), and the best is kept;
- a window is discarded when a reader found nothing queued or when fewer readers were running than the limit allows
  (another walk or job held the pool's threads): such a window says nothing about the limit;
- once settled, the readers beyond the limit return their pool threads;
- the settled limit is remembered per pool size, and the next walk of the process on a pool of that size starts its
  search there (`tsc -b`, watch and the language server walk again and again). It is a start, not an answer: every
  walk searches again, so a value from another file system (an in-memory one reads at a flat rate and settles at 1)
  or from another load recovers within a few windows.

Every directory is still read exactly once; only the scheduling changed. The search order is tested with synthetic
rates (`tests/integration/vfsmatch/readlimit_test.rs`, among them the M4 curve above) and on real walks through the
queue (`prefetch_test.rs`: a tree that settles mid-walk, and a host panic in a pooled reader).

On next-root the walk measures 2, 4, 8, 5, 3 and settles on 4 (rates ~88k, 140k, 104k, 122k, 126k reads/s); on
date-fns the same. Config time in back-to-back runs: next-root 0.123 -> 0.084 s (a fixed 4 gave 0.081 s); the
interleaved medians under Results, which alternate with `main` and include the busier moments, are 133 -> 115 ms.

Rejected on the way: a fixed limit from the performance-core count (`hw.perflevel0.physicalcpu`) and a fixed 4 on
macOS, both because they encode the machine; parsing the matched files during the walk (a prototype behind a switch:
identical output on all 22 projects, but the files' reads queue behind the walk's opens: next-root -0.6%, typeorm
+5.8%, sentry +2.5%, peak RSS up to +4%).

## Results

hyperfine 2.0.0, `TSRS_FAST=1`, against `main` (`514f4ae3`), every project measured the same way: alternating
rounds (base first, then candidate first), each started only once the 1-minute load average was below 2, 2 warmup
runs per round, medians. Default checkers: 4 rounds of 8 runs per binary. Single-threaded instructions
(`RAYON_NUM_THREADS=1 --checkers 1`): 2 rounds of 3 runs.

| project | wall ms | instructions G | peak RSS MiB |
| --- | --- | --- | --- |
| next-root | 320.4 -> 282.6 (-11.81%) | 17.214 -> 17.172 (-0.25%) | 412 -> 412 (-0.04%) |
| typeorm | 139.4 -> 134.3 (-3.67%) | 7.122 -> 7.124 (+0.02%) | 211 -> 212 (+0.16%) |
| date-fns | 93.4 -> 90.2 (-3.44%) | 4.348 -> 4.341 (-0.16%) | 156 -> 155 (-0.10%) |
| vscode | 1151.9 -> 1148.5 (-0.30%) | 77.176 -> 77.162 (-0.02%) | 1791 -> 1792 (+0.05%) |
| lobehub | 4698.0 -> 4688.9 (-0.19%) | 312.566 -> 313.243 (+0.22%) | 4713 -> 4645 (-1.43%) |
| formbricks-web | 792.3 -> 795.0 (+0.34%) | 53.282 -> 53.305 (+0.04%) | 1527 -> 1526 (-0.09%) |
| supabase-studio | 876.4 -> 871.5 (-0.56%) | 58.901 -> 58.823 (-0.13%) | 1272 -> 1271 (-0.09%) |
| sentry | 1456.0 -> 1456.2 (+0.01%) | 97.012 -> 96.992 (-0.02%) | 1722 -> 1720 (-0.08%) |
| cal-diy | 708.7 -> 709.4 (+0.09%) | 49.722 -> 49.749 (+0.06%) | 1323 -> 1322 (-0.06%) |
| mui-docs | 1034.0 -> 1036.6 (+0.25%) | 65.727 -> 65.612 (-0.18%) | 1271 -> 1269 (-0.15%) |
| next-packages-next | 257.0 -> 259.3 (+0.91%) | 17.757 -> 17.798 (+0.23%) | 544 -> 546 (+0.38%) |
| webpack | 164.2 -> 162.1 (-1.28%) | 11.642 -> 11.633 (-0.08%) | 398 -> 398 (-0.09%) |
| xstate-main | 112.9 -> 112.3 (-0.49%) | 6.627 -> 6.625 (-0.03%) | 220 -> 220 (+0.04%) |
| nuxt | 190.3 -> 190.1 (-0.09%) | 11.608 -> 11.676 (+0.59%) | 386 -> 388 (+0.32%) |
| storybook | 174.3 -> 173.9 (-0.26%) | 12.002 -> 12.011 (+0.08%) | 384 -> 384 (+0.08%) |
| playwright | 146.1 -> 143.5 (-1.80%) | 9.530 -> 9.529 (-0.00%) | 361 -> 362 (+0.26%) |
| drizzle-orm | 158.7 -> 160.4 (+1.03%) | 11.016 -> 11.185 (+1.53%) | 389 -> 393 (+1.14%) |
| t3code-server | 784.0 -> 772.9 (-1.42%) | 51.755 -> 51.851 (+0.19%) | 1212 -> 1213 (+0.01%) |
| mikro-orm | 732.9 -> 740.1 (+0.98%) | 50.342 -> 50.327 (-0.03%) | 1318 -> 1319 (+0.07%) |
| opencode-core | 1025.3 -> 1022.6 (-0.27%) | 58.021 -> 58.010 (-0.02%) | 1309 -> 1310 (+0.13%) |
| Compiler | 47.4 -> 47.5 (+0.24%) | 1.702 -> 1.701 (-0.01%) | 72 -> 72 (+0.00%) |
| Compiler-Unions | 71.7 -> 71.7 (-0.02%) | 3.063 -> 3.061 (-0.05%) | 77 -> 77 (+0.28%) |

The projects at +0.9% to +1.0% (next-packages-next, mikro-orm, drizzle-orm) spend at most 8 ms in config (below), so
that difference is not the walk; drizzle-orm's instructions and peak RSS moved by -1.5% / -0.8% in an earlier pass of
the same change. lobehub, -2.5% in an earlier pass on a quieter machine, is -0.2% here.

Single-threaded instructions (the walk then runs one reader, so this is the cost of the reader loop itself):

| project | instructions G |
| --- | --- |
| next-root | 15.701 -> 15.698 (-0.02%) |
| typeorm | 6.461 -> 6.460 (-0.01%) |
| date-fns | 3.795 -> 3.795 (-0.01%) |
| vscode | 69.543 -> 70.526 (+1.41%) |
| lobehub | 149.034 -> 149.691 (+0.44%) |
| formbricks-web | 35.056 -> 35.259 (+0.58%) |
| supabase-studio | 39.285 -> 40.319 (+2.63%) |
| sentry | 71.915 -> 71.904 (-0.02%) |
| cal-diy | 26.857 -> 26.856 (-0.00%) |
| mui-docs | 32.308 -> 32.300 (-0.02%) |
| next-packages-next | 14.927 -> 14.927 (-0.00%) |
| webpack | 9.041 -> 9.040 (-0.01%) |
| xstate-main | 5.219 -> 5.219 (-0.00%) |
| nuxt | 8.500 -> 8.500 (+0.00%) |
| storybook | 8.384 -> 8.384 (-0.01%) |
| playwright | 6.398 -> 6.409 (+0.17%) |
| drizzle-orm | 5.120 -> 5.122 (+0.05%) |
| t3code-server | 29.981 -> 29.982 (+0.00%) |
| mikro-orm | 36.685 -> 36.678 (-0.02%) |
| opencode-core | 21.269 -> 21.270 (+0.01%) |
| Compiler | 1.458 -> 1.458 (-0.00%) |
| Compiler-Unions | 2.498 -> 2.498 (-0.00%) |

The outliers are not the change: single-threaded instruction counts of supabase-studio, vscode and lobehub are
bimodal on `main` too (supabase-studio: 39.26 G in most runs, 40.30 G in some; 16 runs of each binary gave one high
run on `main` and none on this branch), and the 6 runs per binary above happened to catch the high mode on this
branch only. Medians of the 16 runs: 39.26 G on both.

`Config time` (medians of 7 interleaved runs, projects with at least 5 ms):

| project | config time ms (median of 7) |
| --- | --- |
| vscode | 34 -> 26 |
| mui-docs | 6 -> 7 |
| cal-diy | 7 -> 7 |
| formbricks-web | 15 -> 14 |
| supabase-studio | 14 -> 13 |
| t3code-server | 5 -> 4 |
| mikro-orm | 5 -> 5 |
| next-packages-next | 8 -> 8 |
| next-root | 133 -> 115 |
| nuxt | 5 -> 6 |
| typeorm | 27 -> 20 |
| date-fns | 18 -> 14 |
| lobehub | 63 -> 48 |
| sentry | 22 -> 23 |

## Not verified

- Only this M4. Linux and other Macs search their own limit, but none was measured; on a machine where reads scale
  to the full pool, a walk spends its first windows below it.
- Walks shorter than a few windows (under ~1,300 directories after the 64 read inline) end while still searching.
- Each window measures a different part of the tree; the 3% margin and 256-read windows were chosen from next-root's
  window-to-window spread, not derived.
