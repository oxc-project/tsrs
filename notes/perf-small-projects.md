# perf-small-projects: where 60-150 ms go, and three loader changes

Question (2026-12-30): on small projects at 16 cores another port of the Go compiler, FTL TS (`ftl-ts` 0.25.2, C++,
MIT), takes 0.3-0.5 of the time of `tsrs --fast`. Which steps are the difference, and which can tsrs drop?

Machines: c8a.4xlarge (x86-64) and m8g.4xlarge (arm64), 16 vCPUs, release builds, runs of the binaries alternating, one
process at a time. Base is 9ce42d10. The steps come from builds with clock marks (not committed); the time to print
the marks is taken out. The `ftl-ts` steps are from another machine of the same type, where the base took 0-4% less.

## Where the time goes

x86, `--fast --noEmit`, ms, each cell "base / with the changes below / `ftl-ts`".

16 cores, median of 11 runs:

| step | date-fns | drizzle-orm | playwright | xstate | typeorm |
| --- | ---: | ---: | ---: | ---: | ---: |
| process start, command line, worker threads | 2.3 / 2.3 / 0.9 | 2.2 / 2.4 / 0.9 | 2.3 / 2.4 / 0.9 | 2.3 / 2.4 / 0.9 | 2.2 / 2.3 / 0.9 |
| config and file list | 5.3 / 5.1 / 2.5 | 1.4 / 1.4 / 0.8 | 1.9 / 2.0 / 1.0 | 1.5 / 1.5 / 0.8 | 7.2 / 7.1 / 3.4 |
| look up root files | 1.6 / 1.6 / 0.3 | 0.4 / 0.4 / 0.0 | 0.6 / 0.6 / 0.1 | 0.4 / 0.4 / 0.0 | 1.6 / 1.6 / 0.2 |
| load: read, resolve, parse, bind | 29.8 / 19.3 / 6.9 | 12.3 / 13.2 / 5.0 | 19.0 / 16.3 / 7.8 | 16.7 / 14.3 / 5.4 | 34.9 / 25.5 / 9.7 |
| collect files, options, syntax and program errors | 2.5 / 2.3 / 1.1 | 1.6 / 1.6 / 0.8 | 1.3 / 1.4 / 0.8 | 1.3 / 1.3 / 0.7 | 3.6 / 3.4 / 2.1 |
| shared library lists | 1.6 / 1.5 / 0.0 | 0.9 / 0.9 / 0.0 | 1.4 / 1.5 / 0.0 | 1.5 / 1.4 / 0.0 | 0.8 / 0.9 / 0.0 |
| create checkers | 2.0 / 2.1 / 0.8 | 1.2 / 1.2 / 0.5 | 1.9 / 2.0 / 0.9 | 1.9 / 1.9 / 0.8 | 1.0 / 1.0 / 0.4 |
| divide files over checkers | 1.7 / 1.7 / 0.0 | 0.7 / 0.8 / 0.0 | 1.3 / 1.3 / 0.0 | 0.5 / 0.5 / 0.0 | 3.3 / 3.3 / 0.0 |
| check | 13.0 / 12.8 / 12.6 | 109.8 / 110.7 / 34.6 | 84.6 / 80.9 / 45.5 | 89.2 / 89.2 / 40.5 | 39.6 / 39.7 / 25.8 |
| declaration diagnostics as a pass | 11.5 / 11.4 / 0.1 | 0.1 / 0.1 / 0.0 | 0.1 / 0.1 / 0.0 | 0.0 / 0.0 / 0.0 | 0.1 / 0.1 / 0.0 |
| exit after `main` returns | 6.1 / 6.3 / 0.8 | 12.1 / 10.7 / 0.9 | 9.7 / 9.5 / 1.0 | 6.4 / 6.3 / 0.9 | 8.4 / 7.9 / 0.9 |
| total | 77.9 / 66.7 / 25.7 | 142.1 / 144.7 / 43.4 | 124.3 / 119.2 / 58.2 | 122.0 / 120.7 / 50.1 | 103.4 / 94.7 / 43.5 |

One core, median of 5 runs. tsrs runs 4 checkers here, `ftl-ts` one; with one checker tsrs needs 281 / 514 / 689 / 536 /
603 ms in all. The build with the changes has more marks inside loading, which cost it 1-7 ms here; without marks the
two builds are within 0.5% of each other.

| step | date-fns | drizzle-orm | playwright | xstate | typeorm |
| --- | ---: | ---: | ---: | ---: | ---: |
| process start, command line, worker threads | 1.5 / 1.5 / 0.5 | 1.5 / 1.5 / 0.5 | 1.5 / 1.6 / 0.5 | 1.5 / 1.5 / 0.5 | 1.6 / 1.6 / 0.5 |
| config and file list | 10.3 / 10.5 / 7.5 | 1.3 / 1.3 / 0.7 | 2.0 / 2.0 / 1.3 | 1.3 / 1.3 / 0.8 | 15.5 / 15.5 / 12.5 |
| look up root files | 4.4 / 4.4 / 0.4 | 1.0 / 1.0 / 0.0 | 1.7 / 1.7 / 0.0 | 0.7 / 0.7 / 0.0 | 7.5 / 7.4 / 0.1 |
| load: read, resolve, parse, bind | 107.3 / 111.8 / 52.7 | 94.2 / 96.9 / 49.2 | 151.7 / 153.8 / 86.2 | 116.7 / 119.0 / 56.9 | 162.6 / 164.3 / 99.1 |
| collect files, options, syntax and program errors | 3.4 / 2.9 / 1.1 | 1.8 / 1.9 / 0.6 | 1.1 / 1.7 / 0.7 | 1.1 / 1.2 / 0.7 | 4.9 / 4.9 / 2.1 |
| shared library lists | 8.3 / 8.3 / 0.0 | 4.6 / 4.8 / 0.0 | 8.1 / 7.8 / 0.0 | 8.6 / 8.8 / 0.0 | 3.0 / 3.1 / 0.0 |
| create checkers | 2.9 / 2.9 / 0.7 | 1.9 / 2.0 / 0.4 | 2.5 / 2.9 / 1.0 | 2.6 / 2.8 / 0.9 | 1.3 / 1.3 / 0.4 |
| divide files over checkers | 2.4 / 2.3 / 0.0 | 1.4 / 1.4 / 0.0 | 1.9 / 1.9 / 0.0 | 1.6 / 1.6 / 0.0 | 4.5 / 5.0 / 0.0 |
| check | 141.8 / 141.7 / 102.2 | 662.1 / 665.0 / 289.3 | 754.4 / 754.4 / 385.7 | 551.4 / 554.9 / 297.8 | 495.4 / 495.1 / 283.1 |
| declaration diagnostics as a pass | 41.1 / 39.6 / 0.0 | 0.0 / 0.0 / 0.0 | 0.0 / 0.0 / 0.0 | 0.0 / 0.0 / 0.0 | 0.0 / 0.0 / 0.0 |
| exit after `main` returns | 3.7 / 4.0 / 0.7 | 6.0 / 6.2 / 0.6 | 5.9 / 6.0 / 1.0 | 4.8 / 5.0 / 0.9 | 5.4 / 5.4 / 0.8 |
| total | 327.7 / 330.1 / 166.0 | 775.8 / 782.2 / 341.4 | 931.6 / 933.6 / 476.6 | 691.0 / 697.0 / 358.5 | 701.5 / 703.4 / 398.7 |

- **Loading** ran in dependent rounds where the walk ahead did not reach: 12 rounds, 114 ms of work in 37 ms of wall
  time on date-fns (arm64).
- **Exit** is the kernel giving back 25,000-40,000 4 KiB pages. Not changed here; large heap pages remove most of it.
- **Check** on drizzle-orm is repeated work. From 1 to 16 checkers tsrs runs 2.9x the instructions, `ftl-ts` 1.3x. Five
  comparisons of 20-33 ms, one or two per database dialect, are done again by every checker that touches the dialect:
  a 63-node file that costs 0.0 ms with one checker costs 33 ms on another. `ftl-ts` shares measured variances between
  checkers, which is not exact (notes/perf-heavy-files.md) and was not tried again.
- **One core**: `ftl-ts` runs 0.52-0.65 of the user instructions of tsrs with one checker. A two-file project with the
  default libraries takes 16.5 ms against 2.0 (16 cores: 12.7 before, 11.1 now, against 2.5), because `ftl-ts` carries
  the library files parsed and bound in its executable. That is the persisted front end of docs/PERSISTED_FRONTEND.md;
  its conditions for starting have not changed.

## What changed

1. **Imports the compiler adds** (`importHelpers`' `tslib`, the automatic JSX runtime) are resolved in the parallel
   prefetch. They were resolved one by one on the program thread, most of a 19 ms sequential load on typeorm (arm64),
   where every module has one.
2. **The walk ahead follows `/// <reference lib>` and the automatic type directives.** notes/perf-frontend-64.md
   rejected the lib chain because rounds 2-9 are about 1 ms on vscode. vscode names `lib.dom.d.ts` through its `lib`
   option, so the largest file is a root there. In a program that reaches it through a reference, the rounds serialize
   it behind the chain. Each file of a round is now a job of its own, the libs first: rayon otherwise gave a thread a
   run of up to n/16 files, and in xstate and playwright the `vite` config files, which lead to most of `node_modules`,
   waited 6 ms behind `lib.dom.d.ts`.
3. **The walk runs in programs with project references** (date-fns, lobehub, sentry). It was off because redirect
   lookups record symlink state. They do that only with `preserveSymlinks`, where it stays off. It also stays off for
   programs that size their loading pool (the language server's project loads). It takes a file by the options of the
   project the file belongs to, as the loader does.

## Results

`--fast --noEmit`, base -> with the three changes, 16 cores, 9 alternating runs; the ratios are medians of paired runs:

| project | x86, ms | x86 wall | x86 CPU | x86 peak MB | arm64 wall | arm64 CPU | arm64 peak MB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| vscode | 831 -> 830 | -0.1% | +0.3% | 1850 -> 1845 | +0.5% | +1.1% | 1849 -> 1848 |
| xstate-main | 120 -> 118 | -1.9% | -1.7% | 230 -> 231 | -1.7% | 0.0% | 230 -> 229 |
| webpack | 138 -> 132 | -4.7% | -1.3% | 446 -> 442 | +0.1% | -0.2% | 444 -> 444 |
| mui-docs | 634 -> 627 | -0.6% | -0.4% | 1303 -> 1303 | -0.2% | +0.3% | 1307 -> 1306 |
| Compiler | 63 -> 63 | -1.5% | -1.0% | 76 -> 77 | -0.3% | +1.0% | 78 -> 76 |
| Compiler-Unions | 95 -> 95 | -0.3% | -0.2% | 80 -> 79 | +0.1% | +0.3% | 82 -> 79 |
| cal-diy | 550 -> 546 | -1.0% | -0.1% | 1531 -> 1543 | 0.0% | -0.2% | 1550 -> 1538 |
| formbricks-web | 648 -> 635 | -2.1% | -1.4% | 1715 -> 1719 | -0.8% | +0.7% | 1714 -> 1714 |
| supabase-studio | 618 -> 605 | -2.6% | -0.3% | 1434 -> 1435 | -2.0% | +0.8% | 1432 -> 1433 |
| t3code-server | 664 -> 666 | +0.4% | +0.1% | 1341 -> 1340 | +1.0% | +1.7% | 1337 -> 1341 |
| mikro-orm | 582 -> 582 | 0.0% | +0.4% | 1518 -> 1523 | +0.2% | +0.6% | 1517 -> 1515 |
| next-packages-next | 199 -> 189 | -3.7% | -0.5% | 584 -> 582 | -2.9% | +0.9% | 578 -> 578 |
| next-root | 204 -> 190 | -8.0% | -0.1% | 438 -> 441 | -6.5% | +0.4% | 437 -> 437 |
| storybook | 144 -> 135 | -2.2% | -1.5% | 425 -> 421 | -2.7% | +0.6% | 424 -> 424 |
| nuxt | 150 -> 146 | 0.0% | -0.8% | 412 -> 411 | -2.8% | -0.3% | 414 -> 412 |
| playwright | 122 -> 119 | -3.6% | -1.2% | 403 -> 401 | -2.3% | +0.8% | 403 -> 400 |
| drizzle-orm | 150 -> 142 | -3.2% | -0.9% | 467 -> 464 | +2.4% | +2.5% | 458 -> 471 |
| typeorm | 100 -> 89 | -11.0% | +0.6% | 236 -> 235 | -12.8% | +0.4% | 234 -> 236 |
| date-fns | 75 -> 64 | -15.7% | -2.9% | 165 -> 164 | -16.6% | -4.0% | 165 -> 163 |
| opencode-core | 1018 -> 1021 | -0.4% | +0.2% | 1782 -> 1779 | +1.0% | +0.7% | 1780 -> 1781 |
| lobehub | 3775 -> 3694 | -2.6% | -0.5% | 6157 -> 6158 | -2.0% | +0.2% | 6142 -> 6138 |
| sentry | 971 -> 943 | -2.9% | +0.2% | 1872 -> 1882 | -2.5% | +1.1% | 1875 -> 1887 |
| geometric mean of 22 | | -3.2% | -0.6% | -0.1% | -2.4% | +0.4% | -0.3% |

The arm64 CPU figures of the new build are up to 1% too high. That is where the linker put its functions, not work:
vscode retires the same instructions (69.1 G, all threads, default mode), and with both versions linked twice in a
random function order (lld `--shuffle-sections`, 15 runs) the new one takes 0.5-0.7% less time on vscode and 1.1% less
on webpack. A difference of 1% between two builds needs this check before it means anything.

Default mode, 7 runs, geometric means (x86, arm64): wall -1.8%, -0.8%; CPU -0.6%, +0.3%; peak RSS +0.1%, -0.3%. date-fns
-12.1%, -12.0%; typeorm -6.5%, -4.5%; the others between -1.9% and 0.0% on x86 and between -2.1% and +1.6% on arm64. One
core, `--fast`, the five small projects, x86: within 0.5% of the base.

## Tried and not kept

- **Declaration diagnostics during the type check**, in fast mode. With `declaration`, `--noEmit` and no errors, a pass
  over every file follows the check. It waits for the checker with the costliest declarations (date-fns: 11.2 ms, mean
  4.4; opencode-core: 55, mean 35), because only the type-check pass steals. Computing them between the files of the
  check saved 11% on date-fns and 3-4% on opencode-core (arm64), cost 16 MB on date-fns, and **printed wrong errors**.
  `get_diagnostics_of_any_program` asks for the global diagnostics after the check and before the declarations, as Go
  does. Writing declarations can raise one, which Go never prints: TS2589 for a type that only the declaration expands,
  TS2318 for a global that only the declaration needs. Raised during the check it was printed, without a file, and it
  kept the pass that reports the real declaration errors from running; with `noEmitOnError` a clean project emitted
  nothing. The conformance, regression and determinism suites passed all the same. TypeScript reports no error here:

  ```ts
  // dep.d.ts, with `skipLibCheck` and `declaration`
  type Deep<T, A extends 0[] = []> = A["length"] extends 1005 ? T : Deep<T, [0, ...A]>;
  export declare function make(): { a: Deep<number> };
  // use.ts
  import { make } from "./dep";
  export const x = make();
  ```

  What is left of the idea is stealing inside the declaration pass itself, after the global diagnostics (not tried).
- **Assignment without stealing.** `ftl-ts` starts each checker on a contiguous range of program order. With tsrs's
  checkers (16, `file:` assignment) that takes 10.7 G instructions on drizzle-orm against 9.2 G for the locality groups;
  the wall time is not better beyond noise on any of the five projects. Stealing costs instructions (12.3 G) and saves
  the imbalance; both end at 120-126 ms.
- **Fewer thieves per queue at 16 checkers** (`TSRS_STEAL_MAX_THIEVES=1`, `2`, `4`; notes/perf-icount-assign.md left
  this unmeasured): 0-7% less CPU, wall time within noise on eight projects.
- **`with_max_len(8)`** instead of one file per job: the same loading time, and in a two-file project 0.2 ms slower.
- **Fewer inline listings in the include glob** (`INLINE_PREFETCH_LISTINGS`, 64 for `tsc -b`): 16 saves 0.35 ms on
  date-fns and 0.7 ms on typeorm. The rest of the step is the parallel reads (1.7-2.6 ms), the ordered visit (1.2-2.2
  ms) and the extension-priority loop (0.5-0.8 ms).
- Reading ahead has no idle threads left on xstate, playwright, drizzle-orm and typeorm until the last 1-2 ms, so more
  scheduling work in the loader cannot pay there. On date-fns 4 ms remain, a 2 MB `.d.ts` found at the end of a chain.

## Left, in the order of what they are worth

- Exit and page faults: large heap pages (`MIMALLOC_ALLOW_THP=1`) save 8-14 ms on every one of the five and cost
  120-180 MB (arm64).
- The cap of one checker per 32 checked files: xstate gets 7 checkers and takes 157 ms (arm64); with 16 it takes 116.
- Root files are looked up with a `stat` each (1.6 ms on date-fns and typeorm, 4.5 and 7.6 on one core), though the
  include glob has just listed them.
- Dividing files over checkers (3.3 ms on typeorm): about half of `locality_associations` is hashing every parent
  directory of every file, twice. The files are sorted by path, so one walk over the sorted list would give the same
  sums; about 1 ms on typeorm, 0.5 ms on date-fns.
- Checker creation: 1.4 ms per checker against 0.6 in `ftl-ts`.
