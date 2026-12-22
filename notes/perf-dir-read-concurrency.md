# Include-glob directory reads: a read concurrency the walk measures for itself

Measured 2026-12-22 at `514f4ae3` on an Apple M4 (10 cores: 4 performance, 6 efficiency; 16 GB), release builds,
`TSRS_FAST=1`, warm file cache.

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

  Shuffling the order (no siblings opened together), `openat` relative to the parent, `O_EVTONLY`, and copying the
  tree out of `~/Desktop` change nothing. `stat` of the same paths is ~1 us each against ~10 us per `open`. Clamped
  to the efficiency cores (`taskpolicy -c background`) the reads scale with the readers instead, so a read on a slow
  core holds a kernel lock the others wait for. Opening source files has the same shape (3.9k files: 20 ms with 4
  threads, 41 ms with 10), and directory opens and file opens do not overlap with each other (run together: 163 ms
  against 160 ms one after the other), while CPU work does overlap with the walk.
- The optimum is a property of the machine and its load, and Linux scales where macOS does not
  (notes/perf-front-end-fixed-costs.md: a few ms for vscode's walk on 64 threads).

## Change

`vfsmatch::prefetch_listings` runs one reader loop per pool thread over a shared queue (Go's `prefetchDirectories`
shape) instead of one rayon task per directory. A reader starts a read only while fewer than the limit are running.
The limit (`vfsmatch/readlimit.rs`) is measured, not configured:

- after every 256 reads the read rate at the current limit is computed;
- the limit starts at 2 and doubles while the rate improves by more than 3%;
- then the unmeasured neighbours of the best limit are tried until neither is better (a larger limit must beat a
  smaller one by 3%, so a flat curve keeps the fewest readers), and the best is kept;
- a window in which a reader found nothing queued is discarded: a thin queue says nothing about the kernel;
- the settled limit is where the next walk of the same process starts (`tsc -b`, watch rebuilds).

Every directory is still read exactly once; only the scheduling changed.

On next-root the walk measures 2, 4, 8, 5, 3 and settles on 4 (rates ~88k, 140k, 104k, 122k, 126k reads/s); on
date-fns the same. Config time: next-root 0.125 -> 0.084-0.097 s (a fixed 4 gave 0.081 s; the search costs the rest),
date-fns 0.016 -> 0.013 s.

Rejected on the way: a fixed limit from the performance-core count (`hw.perflevel0.physicalcpu`) and a fixed 4 on
macOS, both because they encode the machine; parsing the matched files during the walk (a prototype behind a switch:
identical output on all 22 projects, but the files' reads queue behind the walk's opens: next-root -0.6%, typeorm
+5.8%, sentry +2.5%, peak RSS up to +4%).

## Results

hyperfine 2.0.0, default checkers, `TSRS_FAST=1`, against `main` (`514f4ae3`), alternating rounds of 8 runs per
binary, medians. A first full-catalog pass ran while the machine was loaded (load average ~5); the projects it
flagged were measured again with 6 rounds (48 runs each) on a quiet machine, and those numbers are below.

| project | wall ms | instructions G | peak RSS MiB | run |
| --- | --- | --- | --- | --- |
| date-fns | 94.5 -> 92.2 (-2.47%) | 4.351 -> 4.350 (-0.00%) | 155 -> 155 (+0.04%) | quiet, 48 runs |
| typeorm | 140.5 -> 135.4 (-3.64%) | 7.142 -> 7.137 (-0.06%) | 212 -> 212 (-0.07%) | quiet, 48 runs |
| next-root | 328.7 -> 299.7 (-8.82%) | 17.183 -> 17.171 (-0.07%) | 412 -> 412 (-0.13%) | quiet, 48 runs |
| drizzle-orm | 173.2 -> 172.2 (-0.61%) | 11.210 -> 11.043 (-1.49%) | 393 -> 390 (-0.81%) | quiet, 48 runs |
| lobehub | 4904.1 -> 4782.4 (-2.48%) | 312.681 -> 312.277 (-0.13%) | 4654 -> 4659 (+0.11%) | quiet, 48 runs |
| vscode | 1333.4 -> 1332.0 (-0.10%) | 77.103 -> 77.107 (+0.00%) | 1792 -> 1791 (-0.05%) | first pass, 32 runs |
| formbricks-web | 916.1 -> 918.5 (+0.27%) | 53.198 -> 53.194 (-0.01%) | 1526 -> 1526 (-0.01%) | first pass, 32 runs |
| supabase-studio | 1020.7 -> 1022.8 (+0.21%) | 58.849 -> 58.815 (-0.06%) | 1272 -> 1271 (-0.08%) | first pass, 32 runs |
| sentry | 1673.0 -> 1677.2 (+0.25%) | 96.939 -> 97.035 (+0.10%) | 1722 -> 1725 (+0.20%) | first pass, 32 runs |
| cal-diy | 837.3 -> 843.6 (+0.74%) | 49.582 -> 49.584 (+0.00%) | 1317 -> 1319 (+0.15%) | first pass, 32 runs |
| mui-docs | 1190.1 -> 1192.3 (+0.18%) | 65.617 -> 65.680 (+0.10%) | 1271 -> 1272 (+0.14%) | first pass, 32 runs |
| next-packages-next | 314.3 -> 314.7 (+0.11%) | 17.764 -> 17.743 (-0.12%) | 544 -> 544 (-0.03%) | first pass, 32 runs |
| webpack | 200.1 -> 201.1 (+0.53%) | 11.633 -> 11.644 (+0.09%) | 399 -> 399 (-0.07%) | first pass, 32 runs |
| xstate-main | 138.4 -> 138.1 (-0.27%) | 6.630 -> 6.626 (-0.07%) | 220 -> 220 (-0.08%) | first pass, 32 runs |
| nuxt | 228.6 -> 228.2 (-0.16%) | 11.612 -> 11.595 (-0.15%) | 387 -> 386 (-0.29%) | first pass, 32 runs |
| storybook | 215.7 -> 215.4 (-0.12%) | 12.035 -> 11.996 (-0.33%) | 383 -> 382 (-0.11%) | first pass, 32 runs |
| playwright | 177.0 -> 177.5 (+0.27%) | 9.469 -> 9.530 (+0.65%) | 361 -> 361 (+0.06%) | first pass, 32 runs |
| t3code-server | 951.6 -> 939.1 (-1.30%) | 51.913 -> 51.867 (-0.09%) | 1219 -> 1214 (-0.37%) | first pass, 32 runs |
| mikro-orm | 902.4 -> 906.0 (+0.40%) | 50.308 -> 50.310 (+0.00%) | 1319 -> 1319 (+0.05%) | first pass, 32 runs |
| opencode-core | 1189.4 -> 1186.4 (-0.26%) | 57.809 -> 57.846 (+0.06%) | 1308 -> 1310 (+0.17%) | first pass, 32 runs |
| Compiler | 52.1 -> 52.1 (-0.11%) | 1.702 -> 1.702 (+0.02%) | 72 -> 72 (+0.00%) | first pass, 32 runs |
| Compiler-Unions | 81.0 -> 80.6 (-0.51%) | 3.063 -> 3.063 (-0.00%) | 77 -> 77 (+0.04%) | first pass, 32 runs |

## Not verified

- Only this M4. Linux and other Macs should find their own limit; that is the point, but it is not measured.
- Walks shorter than a few windows (under ~1,000 directories after the 64 read inline) end while still searching;
  their cost is a few ms at most either way.
