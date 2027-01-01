# perf-build-fast-defaults: builders and per-project checkers for `-b --fast`

Issue #1223: `tsrs -b` always ran 4 builders, and every project's program got 4 checkers, whatever the machine and
however small the project. On a 32-vCPU runner a cold `-b --force --fast` of a 62-project Vue monorepo (1,500
SFCs through the Vize content mapper) took 984 ms; `--builders 8` took 795 ms, and 4 checkers per small project
created 1.63x the types of `--checkers 1`.

Without `--fast` nothing changes: 4 builders and 4 checkers per project, as in tsgo. With `--fast` (or `TSRS_FAST=1`),
and with neither `--builders`, `--checkers` nor `--singleThreaded`:

- **Builders**: the greater of the core count up to 8 and a quarter of the cores, from 4 to 16 (8 on 8-35 cores;
  `fast_build_builders`).
- **Checkers of a project**: one per 32 type-checked files, at least one per 8 cores (1 to 4) and at most what the
  program would get checked alone under `--fast` (`fast_build_checkers`). The default builders times a small project's
  checkers is the core count (8 x 1 on 8 cores, 8 x 2 on 16, 8 x 4 on 32, 16 x 4 on 64), and a large project gets a
  whole machine's checkers.
- **Checker budget**: a builder starts compiling a project only when the checkers of the projects being compiled,
  with this one's, stay within 2 per core (the orchestrator's `CheckerBudget`). The count is estimated from the
  project's root files, so a pool can end up larger than its reservation when imports add checked files, and a
  finished project's checker memory can outlive its reservation until cleanup. Small projects never wait; a graph
  of large projects builds fewer of them at once.

`--builders` still sets the builder count and `--checkers` the checker count. Either one turns the machine sizing
off: the other count stays at Go's 4 and the budget is off. The count a project gets depends only on the machine
and the project, never on what else is running, so it is the same in
every run on a machine: a count taken from the projects running at the time would make fast-mode output depend on
scheduling. As before in fast mode, TypeScript's history-dependent diagnostics and the `--extendedDiagnostics`
counters can change with the count, and so with the machine.

## Setup

- AWS `m8g.8xlarge` (32 Graviton4 cores, no SMT); 4, 8 and 16 cores emulated on the same box with `taskset -c`
  (`available_parallelism` follows the affinity mask). One `c7i.8xlarge` (Xeon 8488C, 16 cores x 2 threads) for
  x86.
- Release builds of main (`e0600501`) and the branch, built on the box. Cold `-b --force`, configurations
  interleaved, medians of 5 runs (3 for the sweeps). CPU is user + sys of the process tree (the Vize mapper
  included), RSS the largest process.
- Fixtures on a RAM disk. On the box's EBS volume (3,000 IOPS) the emit-heavy fixtures were bound by the block
  layer's writeback throttling: an off-CPU profile showed builders in `wbt_wait`, and a project's time grew in
  proportion to how many ran at once (24 projects of 250 files at 32 cores: 240 ms each with 2 builders, 1,043 ms
  with 8, same total CPU). On the RAM disk it stayed flat (200-221 ms). The first sweeps ran on EBS and are not
  used.
- Fixtures:
  - **vize**: the issue's reproduction (62 composite projects, 8 levels, 22-43 files each, `emitDeclarationOnly`,
    72 planted diagnostics; `vize@0.826.0`, `vue@3.6.0-beta.10`, `--runExternalCode`).
  - **small62**: a generated solution of the same shape: a kit of generic types (`Paths<T>`, `DeepReadonly<T>`,
    a store and component factory) and 60 feature projects of 20 or 40 files in 6 levels plus an app, JS and
    declaration emit, 2 planted errors. Its shared types weigh more against per-file work than vize's do.
  - **medium24**: 22 projects of 250 files in 3 levels plus a 250-file app.
  - **bigmid / bigend / bigpar**: a 1,500-file project with 40 small ones: one every other project depends on, an
    app that depends on all of them, or a library built beside 30 small projects.

## How the numbers were picked

Builders x checkers per project, with explicit `--builders` and `--checkers` (wall ms, median of 3; main's 4 x 4 for
vize is a median of 5):

| cores | small62 best | small62 4 x 4 | vize best | vize 4 x 4 | medium24 best | medium24 4 x 4 |
| ---: | --- | ---: | --- | ---: | --- | ---: |
| 4 | 4-8 x 1: 1,710-1,814 | 2,143 | 4-16 x 1: 2,879-2,908 | 3,488 | 8-16 x 2-4: 4,770-4,855 | 4,807 |
| 8 | 8-16 x 1-2: 1,083-1,102 | 1,248 | 8-16 x 1-2: 1,821-1,853 | 2,029 | 8 x 4: 2,564 | 2,613 |
| 16 | 16 x 2-4: 762; 8 x 4: 794 | 881 | 8-16 x 2-4: 1,274-1,317 | 1,458 | 4-16 x 8: 1,510-1,611 | 1,755 |
| 32 | 8-16 x 4: 573-578 | 836 | 8-16 x 4: 1,036-1,043 | 1,381 | 8-16 x 8: 1,034-1,075 | 1,699 |

- One checker per small project wins on 4 and 8 cores: the builders already fill the machine, and each checker
  builds its own copy of the shared types (vize: 59 G instructions at 1 checker, 84 G at 4). On 32 cores 4 per
  project win: the 8-level chain of projects that wait for each other decides the wall time, and more checkers
  shorten each link. One checker per 8 cores fits both.
- 8 builders are enough up to 32 cores. On vize at 32 cores, 16 builders x 4 checkers matched 8 x 4 (1,030 vs
  1,058 ms) for 576 instead of 474 MB peak; at 16 cores 16 x 2 was 3% faster than 8 x 2 for 24% more memory.
- Large projects: the 1,500-file project with 4 checkers (like small ones) left the build no faster than main
  (bigend at 32 cores: 1,574 ms against main's 1,729); with the count a lone program gets, 692 ms.
- The budget: medium24 projects get 7 checkers at 8-32 cores. Without a budget, 8 of them at once on 8 cores took
  3% longer than main for 53% more peak memory (2,560 vs 2,484 ms, 790 vs 516 MB); with 2 checkers per core, 2 at
  once took 6% longer for 30% less (2,636 ms, 361 MB). At 16 cores it is -13% wall for +4% memory instead of
  -17% for +48%. It did not change the small-project fixtures (vize at 32 cores: 1,040 vs 1,029 ms).

## Results

main `--fast` against the branch `--fast`, m8g.8xlarge, medians of 5:

| fixture | cores | wall | CPU | peak RSS | instructions |
| --- | ---: | ---: | ---: | ---: | ---: |
| vize | 4 | 3,453 → 2,860 ms (-17%) | 12.8 → 9.3 s (-27%) | 267 → 163 MB (-39%) | 82.9 → 59.2 G (-29%) |
| vize | 8 | 1,987 → 1,859 ms (-6%) | 13.0 → 9.6 s (-27%) | 279 → 255 MB (-8%) | 83.0 → 59.2 G (-29%) |
| vize | 16 | 1,437 → 1,323 ms (-8%) | 14.0 → 12.2 s (-13%) | 299 → 349 MB (+17%) | 83.5 → 68.9 G (-18%) |
| vize | 32 | 1,373 → 1,036 ms (-25%) | 16.0 → 16.0 s (0%) | 305 → 431 MB (+42%) | 85.6 → 84.8 G (-1%) |
| small62 | 4 | 2,138 → 1,767 ms (-17%) | 7.8 → 6.0 s (-23%) | 215 → 130 MB (-39%) | 55.5 → 44.9 G (-19%) |
| small62 | 8 | 1,197 → 1,057 ms (-12%) | 8.1 → 6.3 s (-22%) | 230 → 227 MB (-2%) | 55.5 → 44.9 G (-19%) |
| small62 | 16 | 859 → 821 ms (-4%) | 9.1 → 7.9 s (-13%) | 257 → 308 MB (+20%) | 56.1 → 49.3 G (-12%) |
| small62 | 32 | 822 → 607 ms (-26%) | 11.0 → 10.6 s (-4%) | 301 → 389 MB (+29%) | 58.3 → 57.4 G (-1%) |
| medium24 | 4 | 4,678 → 4,800 ms (+3%) | 17.5 → 17.1 s (-2%) | 499 → 319 MB (-36%) | 130.2 → 130.1 G (0%) |
| medium24 | 8 | 2,605 → 2,706 ms (+4%) | 17.3 → 18.0 s (+4%) | 524 → 382 MB (-27%) | 130.2 → 134.2 G (+3%) |
| medium24 | 16 | 1,761 → 1,551 ms (-12%) | 17.3 → 18.7 s (+8%) | 570 → 589 MB (+3%) | 130.6 → 134.5 G (+3%) |
| medium24 | 32 | 1,666 → 1,097 ms (-34%) | 18.9 → 19.8 s (+5%) | 572 → 860 MB (+50%) | 132.1 → 135.4 G (+2%) |
| bigmid | 4 | 3,238 → 2,904 ms (-10%) | 11.0 → 9.3 s (-15%) | 428 → 429 MB (0%) | 78.0 → 68.1 G (-13%) |
| bigmid | 8 | 2,382 → 1,584 ms (-33%) | 11.5 → 9.7 s (-16%) | 419 → 451 MB (+8%) | 78.2 → 68.5 G (-12%) |
| bigmid | 16 | 2,081 → 1,075 ms (-48%) | 12.5 → 11.5 s (-8%) | 420 → 485 MB (+16%) | 79.0 → 73.3 G (-7%) |
| bigmid | 32 | 2,036 → 898 ms (-56%) | 14.8 → 14.6 s (-1%) | 421 → 549 MB (+30%) | 81.0 → 81.1 G (0%) |
| bigend | 4 | 2,655 → 2,420 ms (-9%) | 9.1 → 8.0 s (-12%) | 536 → 484 MB (-10%) | 67.6 → 61.1 G (-10%) |
| bigend | 8 | 1,994 → 1,299 ms (-35%) | 9.4 → 8.2 s (-12%) | 556 → 522 MB (-6%) | 67.7 → 61.4 G (-9%) |
| bigend | 16 | 1,760 → 856 ms (-51%) | 9.9 → 9.3 s (-6%) | 566 → 580 MB (+2%) | 68.2 → 64.9 G (-5%) |
| bigend | 32 | 1,718 → 692 ms (-60%) | 11.2 → 11.0 s (-2%) | 557 → 616 MB (+11%) | 69.7 → 69.8 G (0%) |
| bigpar | 4 | 2,592 → 2,203 ms (-15%) | 9.1 → 8.1 s (-11%) | 513 → 473 MB (-8%) | 66.7 → 61.2 G (-8%) |
| bigpar | 8 | 1,480 → 1,294 ms (-13%) | 9.3 → 8.4 s (-10%) | 521 → 535 MB (+3%) | 66.8 → 61.5 G (-8%) |
| bigpar | 16 | 1,346 → 805 ms (-40%) | 9.8 → 9.3 s (-5%) | 538 → 663 MB (+23%) | 67.2 → 64.7 G (-4%) |
| bigpar | 32 | 1,355 → 560 ms (-59%) | 11.1 → 11.0 s (-1%) | 540 → 725 MB (+34%) | 68.8 → 68.5 G (0%) |

Benchmark catalog projects built with `-b` (medians of 3, 8 and 32 cores): the three that are reference solutions,
date-fns (3 references), sentry (3) and lobehub (1), built with emit on the RAM disk, and vscode and webpack as single
projects with `--noEmit`. Each project reported the same diagnostics on both binaries.

| project | cores | wall | CPU | peak RSS | instructions |
| --- | ---: | ---: | ---: | ---: | ---: |
| date-fns | 8 | 324 → 322 ms (-1%) | 1.1 → 1.0 s (-2%) | 226 → 233 MB (+3%) | 5.3 → 5.3 G (0%) |
| date-fns | 32 | 300 → 278 ms (-7%) | 1.6 → 1.7 s (+6%) | 258 → 306 MB (+19%) | 6.1 → 6.3 G (+4%) |
| sentry | 8 | 4,865 → 3,674 ms (-24%) | 17.7 → 19.8 s (+12%) | 1,775 → 1,987 MB (+12%) | 116.8 → 135.8 G (+16%) |
| sentry | 32 | 4,669 → 2,449 ms (-48%) | 18.1 → 23.3 s (+29%) | 1,829 → 2,427 MB (+33%) | 117.3 → 158.9 G (+35%) |
| lobehub | 8 | 12,990 → 9,684 ms (-25%) | 37.7 → 51.1 s (+35%) | 3,523 → 4,668 MB (+32%) | 272.9 → 387.2 G (+42%) |
| lobehub | 32 | 12,850 → 7,707 ms (-40%) | 39.0 → 66.5 s (+71%) | 3,591 → 6,162 MB (+72%) | 273.4 → 496.0 G (+81%) |
| vscode | 8 | 3,983 → 2,493 ms (-37%) | 14.7 → 15.3 s (+4%) | 2,036 → 2,167 MB (+6%) | 78.2 → 81.9 G (+5%) |
| vscode | 32 | 3,631 → 1,625 ms (-55%) | 14.8 → 16.2 s (+10%) | 2,071 → 2,320 MB (+12%) | 78.3 → 84.9 G (+8%) |
| webpack | 8 | 542 → 404 ms (-26%) | 1.8 → 1.9 s (+10%) | 379 → 416 MB (+10%) | 11.0 → 12.0 G (+9%) |
| webpack | 32 | 568 → 382 ms (-33%) | 2.0 → 2.5 s (+26%) | 395 → 504 MB (+28%) | 11.1 → 13.8 G (+24%) |

A large project now gets the checkers `--fast` gives a program checked alone (16 at 32 cores, 8 at 8) instead of 4,
with that count's memory and duplicated work: lobehub's main project takes 72% more memory at 32 cores.

Without `--fast` the branch matched main in every cell: wall, CPU and peak RSS within run-to-run spread, the same
instructions to 0.1 G.

x86 (`c7i.8xlarge`): vize -14% wall at 4 cores, -6% at 8, -14% at 16 and -23% at the 32 hardware threads, the
issue's runner shape (1,849 → 1,431 ms); small62 -15%, -12%, -6% and -25%; bigend -8%, -34%, -50%, -54%;
medium24 +3%, +2%, -13%, -28%. At 32 threads the CPU time rose 14-40% (more of the threads run on a core's second
hyperthread) and peak RSS 10-52%; on 4 to 16 cores the changes matched Graviton's.

Output: diagnostics, emitted files and `.tsbuildinfo` were byte-identical to main on every fixture at 4, 8 and 32
cores, with and without `--fast`; the counters were identical without `--fast` and differ with it only where the
checker count does.

## Tradeoffs and follow-ups

- More projects in flight and more checkers on large projects raise peak memory at 16-32 cores (+17-50% on the
  generated solutions, +72% on lobehub); fewer checkers per small project lower it at 4-8 cores (up to -39%).
- Graphs of many 250-file projects on 4-8 cores run 3-4% slower than main, for 27-36% less memory.
- 64 cores and more were not measured; the rule extends the 32-core one (16 builders, 4 checkers per small
  project).
- Per-project start and end times in `--extendedDiagnostics` would show the critical path through the reference
  graph (the issue's second request); the measurements here used a temporary log.
- A build on a slow disk is bound by write-back throttling once builders emit faster than the disk takes it; more
  builders do not help there.
