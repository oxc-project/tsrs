# Why the safe compiler uses more memory and time

At `548b951c8`, the [safe storage migration](safe-storage-results.md)
had removed all handwritten unsafe sites. The performance goal remains open.
Against `9cb24ea7c`, every [catalog project](../bench/projects.json) took
longer and had a higher peak RSS. The median changes were **+8.52% elapsed**
and **+19.78% peak RSS**. Instructions fell 1.75%, but cycles per instruction
rose 11.75%. An instruction count alone would have given the wrong answer.

## What caused the memory increase?

The compiler still expects to follow a link without supplying its owner.
The old `P<T>` used a four-byte offset into a reserved address range.
The current [handle](../crates/tsrs_core/src/ptr.rs) stores a borrow.
On this machine a link to a sized record takes eight bytes. A
[typed header](../crates/tsrs_core/src/ptr/record.rs) can also need an
explicit reference to its adjacent payload. A node and a type each grew
from 24 to 32 bytes. An ordinary symbol with its declaration data grew
from 32 to 56 bytes. Instantiated symbols that share data take 24 bytes.

The four configurations below separate retaining files, changing the
pointer and allocation backend, and the rest of the migration.

| Build | Configuration |
| --- | --- |
| A | Original with its normal leaf policy |
| B | Same executable with `TSRS_FREE_LEAVES=0` |
| C | Original with `--features tsrs_core/plain-ptrs` and `TSRS_FREE_LEAVES=0` |
| D | Safe compiler with `TSRS_FREE_LEAVES=0`, equivalent to its ordinary policy here |

| Default checkers, 22 projects | Peak RSS | Elapsed | Instructions | Cycles per instruction |
| --- | ---: | ---: | ---: | ---: |
| A → B | +0.69% | −0.03% | −0.09% | −0.06% |
| B → C | +24.41% | +1.66% | −3.15% | +4.44% |
| C → D | −5.39% | +6.82% | +1.36% | +6.15% |
| A → D | +19.78% | +8.52% | −1.75% | +11.75% |

B → C changes the allocator along with pointer width. Together they
explain most of the rise in resident memory. C → D saved memory on 18
projects, but took longer on all 22. Each entry is the median of the
project ratios for that pair of builds. Adding the percentages
cannot reproduce the overall change.

A separate comparison of `TSRS_FREE_LEAVES=stats` and `keep,stats` on the
original measured the cost of keeping eligible files with tracking on in
both runs. The median cost was 0.25% of peak RSS. VS Code was an exception.
Retaining 2,289 leaf regions added 300 MiB. Only memory was used from
that comparison because other work overlapped it.

## When did the slowdown start?

A second experiment kept early file release off throughout. It used
XState, webpack, VS Code, MikroORM and Drizzle. The two intermediate
builds still used compressed handles and unsafe code. The first includes
the initial four migration commits, which changed record access, field
synchronization, parser speculation, cached views and host lifetimes.
The second binds compressed handles to the lifetime of their graph.

| Against B | Handle | Default RSS | Default elapsed | Serial RSS | Serial elapsed | Serial instructions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `691eef8b7` | 4 B | −1.19% | +5.97% | −1.59% | +4.18% | +1.26% |
| `6b373c292` | 4 B | −5.02% | +6.68% | −4.16% | +4.44% | +3.27% |
| `548b951c8` | 8 B | +19.95% | +12.48% | +18.89% | +9.30% | −0.67% |

The first checkpoint was slower in all 20 single-threaded pairs and 19
of 20 default pairs. These revisions bundle changes, so they do not
isolate the cost of atomic ordering. They do show that restoring compact
handles alone would leave a substantial part of the slowdown unexplained.

In a separate run with `--singleThreaded`, D took 8.81% longer than C
at a median RSS difference of +0.24%. All 20 pairs took longer. With
`--checkers 1` and extended diagnostics, the VS Code check phase went
from 5,056 ms in A to 5,588 ms in D, with the same 2,238,108 types and
3,172,963 instantiations. Four projects had matching counts. MikroORM
created 12 more types and performed 60 more instantiations.

With `--singleThreaded --noCheck`, D already used 24.85% more memory
than A but took only 4.14% longer. That mode still loads and binds files.
Subtracting these peaks from full-run peaks would mix different lifetimes.

On XState with one checker, three Xcode CPU Counters recordings per
configuration showed two effects. From B to C, L1 data load misses per
1,000 speculative load operations rose 16.1%. From C to D, load operations
rose 7.3% and misses per 1,000 operations rose 1.9%. Instruction cache
demand misses rose 15.6% in the second comparison. These events cover
the process. They cannot assign a time cost to a particular field.

## What to change next

* Separate a stored link from a borrowed view. A four-byte index needs an
  owner at lookup. Amortize that owner across a group and count the directory,
  unused slots, cross-file links and lookup loads. In a VS Code allocation
  trace a new eight-byte directory entry per syntax node would cost 135.5 MiB
  just to save 23.6 MiB in node arrays. The same all-record directory lost
  space for node, type and symbol arrays combined on all five projects.
* Keep common reads direct. A compiler experiment that simplified parent
  access displaced source ranges and flags. It saved no peak memory on the
  median project. Borrowing a symbol owner once per operation reduced
  single-threaded instructions by 0.11% across 22 projects. Default peak
  RSS changed by +0.03% and elapsed time by +0.47%. Both experiments stayed outside the compiler.
* Reduce allocations before workers finish. In instrumented development
  runs on the five projects, 97.46–100% of the bytes requested from the
  two graphs still coexisted at the largest sample. Samples were taken at
  checker initialization, worker retirement and exit. They include batch
  capacity and are distinct from RSS. Retiring checker storage earlier at
  the end of a queue has limited scope to reduce this overlap.
* Recover early release separately for projects that benefit. A scoped
  visit must prevent the file's references from escaping through diagnostics,
  bound symbols or checker caches. Keep stable diagnostic data alive across
  the visit. Do not weaken publication or recover pointers from integer keys.

## Measurement details

The release builds used Rust 1.100.1 on the same 14-core Apple M3 Max,
fat LTO, one code generation unit, full debug information and no stripping.
For each pinned project and overlay, use the environment from
[`cleanEnvironment`](../bench/lib.mjs) with `TSRS_FAST=1` and the flags
`-p <config> --noEmit --incremental false --pretty false`. Serial means
`--singleThreaded`. The safe executable was built before changes to
comments and a compile-time layout assertion at the named revision.

Each compiler warmed up once per project and mode. The four measured orders
were ABDC, BCAD, CDBA and DACB, rotated by project. The historical series
used the same schedule with its four revisions. The owner-borrow experiment
alternated two builds over four pairs. Elapsed time includes launching
macOS `/usr/bin/time -l`, which supplied peak RSS and processor counters.
Compiler output and status matched within each group, including projects
that produced diagnostics. Each number below uses the median of four runs
at the default checker count. Cycles per instruction uses the median of
the per-run ratios.

| A → D | Instructions, billions | Peak RSS, MiB | Elapsed, ms | Cycles per instruction |
| --- | ---: | ---: | ---: | ---: |
| vscode | 79.43 → 78.60 | 1882.2 → 2607.4 | 890.0 → 984.5 | +11.58% |
| xstate-main | 6.73 → 6.63 | 223.3 → 274.4 | 116.6 → 127.2 | +8.98% |
| webpack | 12.45 → 12.44 | 438.8 → 511.8 | 140.1 → 154.0 | +10.67% |
| mui-docs | 73.15 → 69.87 | 1421.6 → 1475.5 | 1021.3 → 1090.6 | +8.35% |
| Compiler | 1.72 → 1.68 | 73.8 → 88.7 | 61.8 → 64.2 | +10.33% |
| Compiler-Unions | 3.08 → 2.92 | 79.0 → 95.4 | 89.2 → 95.3 | +12.73% |
| cal-diy | 58.79 → 56.15 | 1561.8 → 1771.6 | 621.7 → 671.0 | +11.73% |
| formbricks-web | 60.14 → 58.48 | 1714.1 → 1996.8 | 704.9 → 762.9 | +12.07% |
| supabase-studio | 64.72 → 61.03 | 1419.5 → 1693.6 | 774.6 → 828.9 | +13.90% |
| t3code-server | 61.55 → 60.97 | 1413.8 → 1832.0 | 639.6 → 722.6 | +15.52% |
| mikro-orm | 53.66 → 51.83 | 1444.5 → 1688.3 | 557.7 → 617.8 | +16.08% |
| next-packages-next | 18.44 → 18.11 | 580.3 → 667.8 | 235.3 → 264.1 | +12.29% |
| next-root | 18.52 → 18.63 | 438.9 → 548.7 | 382.9 → 405.6 | +2.49% |
| storybook | 13.29 → 13.27 | 422.3 → 491.7 | 168.9 → 182.5 | +8.68% |
| nuxt | 12.68 → 12.47 | 428.0 → 492.4 | 188.6 → 202.0 | +8.57% |
| playwright | 10.66 → 10.42 | 408.8 → 472.0 | 135.4 → 139.6 | +1.31% |
| drizzle-orm | 13.22 → 13.46 | 458.9 → 563.0 | 143.5 → 162.8 | +13.34% |
| typeorm | 7.65 → 7.89 | 227.1 → 273.1 | 170.4 → 230.0 | +30.51% |
| date-fns | 4.73 → 4.65 | 169.3 → 205.3 | 134.5 → 136.5 | +1.52% |
| opencode-core | 73.34 → 72.64 | 1601.6 → 2019.2 | 839.4 → 983.9 | +15.07% |
| lobehub | 376.02 → 368.11 | 5747.9 → 6796.3 | 4047.7 → 4537.7 | +12.43% |
| sentry | 105.25 → 101.40 | 1911.7 → 2442.4 | 1234.3 → 1343.1 | +11.77% |

The six projects selected for timing follow-up ran twelve more times per
configuration. All six still took longer. The TypeORM increase fell from
35.0% to 5.9%, which illustrates the uncertainty of individual short runs.
Substituting those six longer comparisons gave catalog medians of +9.46%
elapsed and +19.81% peak RSS. With `TSRS_FAST` unset on the five projects
in the historical comparison, the separate A → D medians were +11.36%
elapsed and +16.39% peak RSS.
