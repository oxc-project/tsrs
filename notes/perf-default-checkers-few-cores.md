# perf-default-checkers-few-cores: `--fast` starts no more checkers than cores

With `--fast`, tsrs started at least 4 checkers whatever the machine. Four is TypeScript's fixed default; the
adaptive rule kept it as its lower limit from the first version on (`4b2daaf5`), and no note had measured fewer than
4 cores. On 1 to 3 cores the extra checkers have no core of their own: they only build again the types another checker
has built. Two changes to `--fast`; default mode keeps TypeScript's 4:

- **Few cores**: the rule is `max(cores / 2, min(cores, 16))`, at most 32, without the lower limit.
- **CPU limits**: a container's CPU limit counts as cores and, with cgroup v2, is rounded up (section 3).

More checkers for small programs were measured too, and rejected (section 4).

| cores | 1 | 2 | 3 | 4 | 8 | 16 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| before | 4 | 4 | 4 | 4 | 8 | 16 |
| after | 1 | 2 | 3 | 4 | 8 | 16 |

Main (`9ce42d10`) against this change, no `--checkers`, medians of 3 rounds (2 for sentry on x86-64 at 1
core); wall / CPU / peak memory, geometric means. 1.5 CPUs is a container's limit, the others are pinned cores. At 4
cores the count is the same, so that column shows the noise:

| programs | 1 core | 1.5 CPUs | 2 cores | 3 cores | 4 cores |
| --- | --- | --- | --- | --- | --- |
| 22 projects, ARM | -26.5% / -26.7% / -19.8% | -14.2% / -10.8% / -11.2% | -15.7% / -14.9% / -10.4% | -6.4% / -7.1% / -4.8% | +0.8% / +0.7% / -0.1% |
| 22 projects, x86-64 | -25.9% / -26.0% / -20.0% |  | -14.2% / -14.2% / -10.5% | -5.7% / -6.8% / -5.3% | +0.5% / +0.3% / +0.1% |
| large private monorepo, ARM | -31.6% / -31.6% / -23.8% | -17.0% / -14.0% / -15.4% | -19.8% / -20.0% / -16.0% | -10.3% / -9.1% / -7.4% | -0.2% / +0.1% / +0.0% |

The x86-64 row and the 4 cores of the first row are from before the last change to how limits are counted (section 3),
which makes no difference on pinned cores.

## 1. Setup

AWS `m8g.4xlarge` (16 Graviton4 cores, no SMT), x86-64 on `c8a.4xlarge`, Ubuntu 24.04. `--fast --noEmit --incremental
false`. Sections 2 to 4 and 6 use the npm 7.1.0 binary and change only `--checkers`; the table above and section 5
compare release builds of main (`9ce42d10`) and the change. Fewer cores are `taskset -c`, which `available_parallelism`
follows. One process at a time, every configuration once per round, the order rotated each round; medians. Programs: the
22 of `bench/projects.json` and a large private monorepo.

## 2. Pinned cores

Wall time of every count over as many checkers as cores (geometric mean of the 22 projects, 2 rounds):

| cores | 1 | 2 | 3 | 4 | 5 | 6 | 8 | 10 | 12 | 16 | 20 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | **1.00** | 1.15 |  | 1.32 |  |  |  |  |  |  |  |
| 2 | 1.46 | **1.00** | 1.06 | 1.12 |  |  |  |  |  |  |  |
| 3 |  | 1.24 | **1.00** | 1.09 |  |  |  |  |  |  |  |
| 4 |  |  | 1.13 | **1.00** |  | 1.09 |  |  |  |  |  |
| 6 |  |  |  | 1.18 |  | **1.00** | 1.08 |  |  |  |  |
| 8 |  |  |  |  |  | 1.11 | **1.00** |  | 1.13 |  |  |
| 12 |  |  |  |  |  |  | 1.13 |  | **1.00** | 1.05 |  |
| 16 |  |  |  |  |  |  | 1.24 |  | 1.10 | **1.00** | 1.04 |

Peak memory, the same way:

| cores | 1 | 2 | 3 | 4 | 5 | 6 | 8 | 10 | 12 | 16 | 20 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | **1.00** | 1.10 |  | 1.25 |  |  |  |  |  |  |  |
| 2 | 0.91 | **1.00** | 1.07 | 1.13 |  |  |  |  |  |  |  |
| 3 |  | 0.93 | **1.00** | 1.05 |  |  |  |  |  |  |  |
| 4 |  |  | 0.95 | **1.00** |  | 1.09 |  |  |  |  |  |
| 6 |  |  |  | 0.92 |  | **1.00** | 1.07 |  |  |  |  |
| 8 |  |  |  |  |  | 0.95 | **1.00** |  | 1.13 |  |  |
| 12 |  |  |  |  |  |  | 0.90 |  | **1.00** | 1.05 |  |
| 16 |  |  |  |  |  |  | 0.85 |  | 0.95 | **1.00** | 1.09 |

The large private monorepo, wall time (2 to 3 rounds):

| cores | 1 | 2 | 3 | 4 | 5 | 6 | 8 | 10 | 12 | 16 | 20 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | **1.00** | 1.21 |  | 1.46 |  |  |  |  |  |  |  |
| 2 | 1.73 | **1.00** | 1.18 | 1.28 |  |  |  |  |  |  |  |
| 3 |  | 1.34 | **1.00** | 1.14 |  |  |  |  |  |  |  |
| 4 |  |  | 1.20 | **1.00** | 1.08 | 1.16 | 1.29 |  |  |  |  |
| 6 |  |  |  | 1.31 |  | **1.00** | 1.19 |  |  |  |  |
| 8 |  |  |  | 1.60 |  | 1.20 | **1.00** | 1.16 | 1.21 |  |  |
| 12 |  |  |  |  |  |  | 1.27 | 1.16 | **1.00** | 1.18 |  |
| 16 |  |  |  |  |  |  | 1.25 |  | 1.00 | **1.00** | 0.99 |

As many checkers as cores is the fastest count at every size from 1 to 16 cores. More checkers than cores never pay:
they cost the time and memory of the types they build again. At 16 cores the monorepo is flat from 12 to 20 checkers,
but the catalog is 10% slower at 12, so the rule above 4 cores stays.

Two hardware threads per core count as two cores, as before: on a `c7i.2xlarge` (6 projects) pinned to one core with
two threads, the usual 2-vCPU machine, 2 checkers were fastest (4 took 1.17x the time, 1 took 1.10x); on two cores with
four threads, 4 were (2 took 1.09x, 3 took 1.04x).

Main against this change, per project (ARM, wall in seconds, and the change in peak memory):

| project | 1 core | memory | 1.5 CPUs | memory | 2 cores | memory | 3 cores | memory |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| vscode | 13.8 -> 12.1 (-12.9%) | -7.3% | 9.37 -> 8.55 (-8.8%) | -3.5% | 7.03 -> 6.49 (-7.7%) | -3.9% | 4.44 -> 4.46 (+0.5%) | -0.4% |
| xstate-main | 0.99 -> 0.77 (-22.1%) | -16.6% | 0.64 -> 0.58 (-9.4%) | -9.8% | 0.52 -> 0.46 (-12.3%) | -8.9% | 0.35 -> 0.32 (-7.7%) | -5.6% |
| webpack | 1.60 -> 1.29 (-19.2%) | -15.3% | 1.10 -> 0.95 (-13.0%) | -7.4% | 0.82 -> 0.73 (-10.5%) | -7.7% | 0.54 -> 0.53 (-2.4%) | -1.2% |
| mui-docs | 6.29 -> 3.55 (-43.6%) | -28.2% | 4.12 -> 3.03 (-26.5%) | -16.7% | 3.08 -> 2.33 (-24.5%) | -14.8% | 1.98 -> 1.74 (-11.9%) | -6.9% |
| Compiler | 0.28 -> 0.23 (-18.1%) | -9.0% | 0.17 -> 0.19 (+11.7%) | -9.1% | 0.17 -> 0.14 (-17.1%) | -6.2% | 0.14 -> 0.13 (-10.1%) | -3.1% |
| Compiler-Unions | 0.41 -> 0.32 (-20.7%) | -12.9% | 0.25 -> 0.26 (+4.5%) | -2.9% | 0.25 -> 0.20 (-19.1%) | -1.5% | 0.19 -> 0.18 (-6.4%) | +1.4% |
| cal-diy | 5.82 -> 3.70 (-36.4%) | -29.1% | 3.94 -> 3.09 (-21.5%) | -16.5% | 2.64 -> 2.36 (-10.6%) | -7.2% | 1.85 -> 1.72 (-7.0%) | -5.3% |
| formbricks-web | 7.18 -> 5.05 (-29.7%) | -20.5% | 4.92 -> 3.88 (-21.3%) | -12.8% | 3.76 -> 2.95 (-21.4%) | -13.2% | 2.35 -> 2.09 (-10.8%) | -7.0% |
| supabase-studio | 7.44 -> 5.34 (-28.2%) | -22.1% | 5.09 -> 4.35 (-14.5%) | -10.1% | 3.86 -> 3.32 (-14.0%) | -9.8% | 2.42 -> 2.32 (-4.1%) | -3.1% |
| t3code-server | 7.95 -> 4.94 (-37.9%) | -29.2% | 5.02 -> 4.11 (-18.1%) | -16.0% | 4.05 -> 3.12 (-23.0%) | -15.7% | 2.58 -> 2.22 (-14.0%) | -10.1% |
| mikro-orm | 8.08 -> 6.32 (-21.8%) | -17.1% | 4.96 -> 4.58 (-7.8%) | -11.9% | 3.94 -> 3.45 (-12.5%) | -11.8% | 2.48 -> 2.29 (-7.9%) | -6.2% |
| next-packages-next | 2.53 -> 2.08 (-18.0%) | -11.2% | 1.68 -> 1.51 (-10.4%) | -3.5% | 1.33 -> 1.17 (-12.1%) | -3.2% | 0.84 -> 0.81 (-4.3%) | -3.5% |
| next-root | 2.00 -> 1.75 (-12.5%) | -12.2% | 1.41 -> 1.24 (-12.4%) | -6.0% | 1.04 -> 0.96 (-7.3%) | -7.8% | 0.69 -> 0.67 (-2.2%) | -2.8% |
| storybook | 1.52 -> 1.12 (-26.2%) | -18.4% | 1.04 -> 0.84 (-19.2%) | -12.7% | 0.80 -> 0.66 (-18.0%) | -12.1% | 0.52 -> 0.49 (-5.9%) | -3.2% |
| nuxt | 1.51 -> 1.18 (-22.0%) | -15.2% | 1.06 -> 0.88 (-16.5%) | -9.5% | 0.82 -> 0.69 (-15.3%) | -11.0% | 0.53 -> 0.50 (-5.2%) | -3.6% |
| playwright | 1.30 -> 0.98 (-24.7%) | -20.7% | 0.87 -> 0.70 (-19.3%) | -12.5% | 0.67 -> 0.55 (-17.2%) | -11.4% | 0.45 -> 0.43 (-4.2%) | -4.7% |
| drizzle-orm | 1.11 -> 0.74 (-33.4%) | -27.5% | 0.75 -> 0.62 (-17.7%) | -16.5% | 0.57 -> 0.49 (-14.8%) | -14.9% | 0.39 -> 0.35 (-8.4%) | -8.8% |
| typeorm | 0.98 -> 0.85 (-13.7%) | -10.1% | 0.68 -> 0.61 (-10.2%) | -5.3% | 0.53 -> 0.49 (-7.4%) | -5.8% | 0.36 -> 0.35 (-4.2%) | -3.1% |
| date-fns | 0.47 -> 0.41 (-12.9%) | -8.9% | 0.35 -> 0.32 (-7.6%) | -3.2% | 0.28 -> 0.27 (-5.9%) | -3.2% | 0.20 -> 0.22 (+9.0%) | -2.3% |
| opencode-core | 6.66 -> 3.11 (-53.3%) | -44.2% | 4.22 -> 2.97 (-29.7%) | -26.5% | 3.39 -> 2.26 (-33.3%) | -25.6% | 2.25 -> 1.89 (-15.8%) | -10.2% |
| lobehub | 32.5 -> 20.2 (-37.7%) | -29.0% | 20.6 -> 16.0 (-22.6%) | -18.1% | 16.2 -> 12.2 (-24.7%) | -18.2% | 10.0 -> 8.98 (-10.6%) | -9.3% |
| sentry | 13.5 -> 10.9 (-19.2%) | -18.9% | 8.92 -> 7.93 (-11.1%) | -11.2% | 6.79 -> 6.04 (-11.1%) | -10.3% | 4.36 -> 4.15 (-4.7%) | -4.7% |

Three runs say little about programs of 0.1 to 0.6 s. Medians of 40 runs per build, alternating:

| project | 1.5 CPUs | 2 cores | 3 cores |
| --- | ---: | ---: | ---: |
| Compiler | -3.4% | -10.6% | -5.3% |
| Compiler-Unions | -14.0% | -17.4% | -0.1% |
| date-fns | -13.9% | -0.7% | +4.1% |
| xstate-main | -13.1% | -10.7% | -5.4% |

Programs under a second have two speeds on pinned cores of a larger machine: the same instructions, but up to 0.15 s in
which Linux keeps two checker threads on one core while another of the pinned cores idles. Main has it too, on other
projects and core counts: on x86-64 at 2 cores it makes webpack 22% and date-fns 27% slower than main, and xstate-main
42% faster. With the machine's other cores switched off, 2 cores never showed it.

With one checker, everything is checked on the thread that asked for it. All of these have a checker thread's 512 MB
stack except one that had the default 2 MB: the thread that computes the declarations' signatures after a cycle of
`--watch` and `-b --watch`. Arrow functions nested 2,000 deep overflowed it, before this change too as soon as one
checker had all of the files. It now has the same stack as the others (test in `watch_linux.rs`).

`--maxMemory` works with one checker too: it retires the checker between two files, as it does with several
(notes/mem-recycle-checkers.md). Before, a pool of one checker never retired it, so `--fast --maxMemory` on one core
would have lost its limit. Peak memory on 1 core, one run each (in brackets checkers retired, CPU seconds):

| program | before, no limit | after, no limit | `--maxMemory` | before | after |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | 1,575 MiB (19.4 s) | 1,463 MiB (17.5 s) | 900M | 1,338 MiB (4, 21.1 s) | 1,219 MiB (6, 19.7 s) |
| sentry | 1,341 MiB (19.7 s) | 1,089 MiB (16.9 s) | 900M | 1,130 MiB (4, 23.0 s) | 901 MiB (2, 19.2 s) |
| sentry | 1,341 MiB (19.7 s) | 1,089 MiB (16.9 s) | 1200M | 1,205 MiB (4, 22.8 s) | 1,100 MiB (0, 16.5 s) |
| lobehub | 3,147 MiB (48.2 s) | 2,241 MiB (32.9 s) | 1800M | 1,959 MiB (45, 210.8 s) | 1,808 MiB (2, 41.6 s) |

## 3. CPU limits

A container with a CPU limit (cgroup v2 `cpu.max`, here `systemd-run --scope -p CPUQuota=`) sees every core but may use
only its share. `std::thread::available_parallelism` reads the limit and rounds it down. The Go runtime rounds it up,
and so does this rule: with a fraction of a CPU to spare, one checker fewer leaves it unused. The large private
monorepo, wall time over 4 checkers under the same limit (2 rounds):

| CPU limit | 1 checker | 2 | 3 | 4 (before) | now |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 0.75 |  |  | 1.00 | 1 |
| 1.5 | 1.12 | 0.87 |  | 1.00 | 2 |
| 2 |  | 0.86 | 0.94 | 1.00 | 2 |
| 2.5 |  | 1.05 | 0.93 | 1.00 | 3 |
| 3 |  |  | 0.94 | 1.00 | 3 |

Rounded down, 1.5 CPUs would get 1 checker and be slower than with the old 4.

`tsrs_core::cores::available` counts: the cores the process may run on (its CPU set), or the tightest limit rounded up
if that is lower. A cgroup's limit also holds for all groups below it, so the process's own group and every one above it
is read. Correcting the standard library's count instead goes wrong where the CPU set is as small as the rounded-down
limit, and where the limit is on a parent group. Everything in tsrs that starts one thread or checker per core asks this
one function: the parse threads (at 1.5 CPUs a second one takes another 4% off), `--fast`'s checkers, `-b --fast`'s
builders and checker budget, and the linter. `tools/lint/source.mjs` checks that. The language server's threads still
follow the standard library, and so does everything under cgroup v1: its limits stay rounded down.

A lint request over several projects shares one budget of threads. At 1.5 CPUs that was one thread; now it is two, as on
2 cores (`tsrs --lint headless`, 6 type-aware rules, medians of 3 runs, the same findings):

| repository | wall | peak memory in MB |
| --- | ---: | ---: |
| drizzle-orm | 3.23 -> 2.18 (-32.5%) | 333 -> 471 (+41.4%) |
| xstate-main | 1.50 -> 1.26 (-16.0%) | 213 -> 238 (+11.7%) |
| storybook | 5.33 -> 3.60 (-32.5%) | 518 -> 710 (+37.1%) |

Counted by their threads, the checkers are as many as they should be with `docker run --cpus`, also together with
`--cpuset-cpus` or `--cgroupns host`, and with limits on nested systemd groups.

## 4. Small programs: measured and rejected

Beyond 4 checkers, a program needs 32 type-checked files per checker. That holds xstate-main (248 files) at 7 checkers
on a 16-core machine. The programs here are 46 of the catalog repositories' own `tsconfig` files with 25 to 571 checked
files, each at the counts that 32, 24, 16, 12, 8 and 4 files per checker give (3 to 4 rounds; 24 and 12 in a second
session with its own runs at 32). Wall time / CPU / peak memory against 32 files per checker, geometric mean of all 46:

| files per checker | ARM, 8 cores | ARM, 16 cores | x86-64, 8 cores | x86-64, 16 cores |
| ---: | --- | --- | --- | --- |
| 24 | -2.4% / +2.3% / +1.9% | -3.8% / +3.9% / +3.8% |  |  |
| 16 | -2.6% / +3.3% / +2.3% | -5.0% / +8.5% / +7.4% | -1.8% / +3.5% / +2.3% | -5.2% / +9.7% / +7.7% |
| 12 | -3.7% / +3.9% / +3.1% | -6.2% / +11.8% / +10.4% |  |  |
| 8 | -3.4% / +6.5% / +4.1% | -6.1% / +16.1% / +13.0% | -1.6% / +6.7% / +4.0% | -5.5% / +18.3% / +13.2% |
| 4 | -3.0% / +8.0% / +5.1% | -5.4% / +21.9% / +16.8% | -1.6% / +8.2% / +4.9% | -5.4% / +24.3% / +16.6% |

16 has most of the gain. Below it the time moves by about a percent, while CPU and memory keep growing. On 16 ARM cores
16 files per checker change the count of 29 of the programs: 7.9% less time on average, 22 faster and 4 slower by more
than 2% (the worst, date-fns' tz package, 44 to 49 ms). Programs with fewer than 18 files want the 4 checkers they have
(on 16 cores, 1 took 1.30x and 2 took 1.09x the time). In the catalog two projects change (main against 16 files per
checker, wall in seconds and the change in peak memory):

| project | 8 cores | memory | 12 cores | memory | 16 cores | memory |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 0.18 -> 0.17 (-5.8%) | +2.3% | 0.17 -> 0.13 (-21.8%) | +14.3% | 0.17 -> 0.14 (-16.5%) | +17.3% |
| drizzle-orm | 0.23 -> 0.22 (-4.9%) | -1.7% | 0.21 -> 0.21 (-0.2%) | -1.4% | 0.20 -> 0.17 (-12.2%) | -5.6% |

The rule stays at 32, because more checkers also change errors more often. An idle checker takes files from the
others, so which files share a checker, and in which order, differs between runs, and some of TypeScript's errors
depend on it. With 16 files per checker, `testdata/flow-memo/expression-in-own-type` (103 files, 6 checkers instead of
4) lost a TS2345 in 27 of 60 runs on a busy 16-core machine, and with it the test `flow_memo_cases_match_tsgo` failed.
Main lost it in none of 60, but in 23 of 60 with `--checkers 5`. TypeScript 7.1.2 loses it when the two files swap
places in the `tsconfig.json`. That is documented (docs/USAGE.md), but not worth 5% of programs that take under half a
second.

## 5. `--build --fast`

`fast_build_checkers` takes its upper limit from the same rule, so a large project of a `-b --fast` build gets at most a
checker per core, where 1 to 3 cores gave it up to 4. Small projects already had one. Cold `-b --force --fast`, main
against this change, wall in seconds and the change in peak memory (medians of 3 runs, 2 for the three real projects):

| build | 1 core | 2 cores | 3 cores | 4 cores |
| --- | ---: | ---: | ---: | ---: |
| `small`, 62 projects | 1.38 -> 1.35 (+0.0%) | 0.74 -> 0.72 (+0.0%) | 0.53 -> 0.51 (+0.0%) | 0.43 -> 0.42 (+4.1%) |
| `big`, 41 projects | 1.61 -> 1.54 (-23.9%) | 0.86 -> 0.82 (-12.8%) | 0.62 -> 0.57 (-1.9%) | 0.47 -> 0.46 (-1.0%) |
| date-fns | 0.73 -> 0.66 (-15.9%) | 0.43 -> 0.42 (-10.0%) | 0.34 -> 0.33 (-4.8%) | 0.29 -> 0.29 (+1.2%) |
| sentry | 13.4 -> 10.8 (-17.5%) | 7.07 -> 6.42 (-10.0%) | 5.19 -> 4.55 (-4.8%) | 3.91 -> 3.83 (-0.4%) |
| lobehub | 29.5 -> 20.5 (-25.9%) | 15.9 -> 13.9 (-16.4%) | 12.3 -> 10.5 (-8.0%) | 9.98 -> 9.83 (-0.2%) |

`small` and `big` are generated: 62 projects of 20 or 40 files in 6 levels, and a 1,500-file project on top of 40 small
ones, both emitting to a RAM disk. At 4 cores the counts are the same. The 2% there is main's file, not its code: a
fresh copy of the same binary took 2% less CPU, as much as this change's. The other columns contain it too. The builder
count keeps its lower limit of 4: on 2 cores fewer builders were slower or equal, on 1 core a single builder would save
another 2-4%.

Under a limit of 1.5 CPUs a build does what it does on 2 cores: up to 2 checkers per project, and a budget of 4 checkers
for the projects that are checked at once (2 per core). Main's budget was 2, so four small projects are now checked at
once instead of two, which takes a little more memory. Main against this change (`ci` profile builds; medians of 3 runs,
2 for the three real projects), wall in seconds and peak memory in MB:

| build | wall | memory |
| --- | ---: | ---: |
| `small` | 1.45 -> 1.47 (+1.4%) | 86 -> 94 (+9.3%) |
| `big` | 1.75 -> 1.67 (-4.6%) | 227 -> 190 (-16.3%) |
| date-fns | 0.82 -> 0.71 (-12.8%) | 203 -> 189 (-7.1%) |
| sentry | 14.2 -> 12.7 (-10.9%) | 1528 -> 1378 (-9.8%) |
| lobehub | 31.9 -> 26.8 (-15.9%) | 3235 -> 2718 (-16.0%) |

## 6. What a further checker repeats

The cost of a further checker is repeated work: types that several files reach are built once per checker. Instructions
and peak memory over one checker, npm 7.1.0, `--fast`:

| project | instructions, 1 checker (G) | 2 | 3 | 4 | 6 | 8 | 12 | 16 | memory 1 checker (MB) | at 8 | at 16 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| opencode-core | 17.3 | 1.29x | 1.53x | 1.72x | 2.23x | 2.34x | 3.19x | 3.72x | 427 | 2.50x | 4.05x |
| lobehub | 119.8 | 1.18x | 1.32x | 1.48x | 1.75x | 1.99x | 2.42x | 2.77x | 2256 | 1.88x | 2.70x |
| drizzle-orm | 4.0 | 1.18x | 1.33x | 1.45x | 1.86x | 2.05x | 2.61x | 2.47x | 184 | 1.92x | 2.24x |
| mui-docs | 24.1 | 1.24x | 1.46x | 1.68x | 1.96x | 2.26x | 2.43x | 2.38x | 687 | 1.81x | 2.02x |
| cal-diy | 20.3 | 1.24x | 1.38x | 1.49x | 1.69x | 1.89x | 2.13x | 2.35x | 706 | 1.74x | 2.20x |
| t3code-server | 25.5 | 1.18x | 1.30x | 1.42x | 1.45x | 1.63x | 1.99x | 1.85x | 666 | 1.71x | 2.01x |
| formbricks-web | 27.5 | 1.10x | 1.19x | 1.29x | 1.38x | 1.52x | 1.67x | 1.80x | 1020 | 1.46x | 1.70x |
| supabase-studio | 30.8 | 1.19x | 1.28x | 1.31x | 1.44x | 1.49x | 1.65x | 1.78x | 798.5 | 1.53x | 1.85x |
| storybook | 6.3 | 1.08x | 1.22x | 1.29x | 1.52x | 1.46x | 1.58x | 1.77x | 265.5 | 1.40x | 1.63x |
| playwright | 5.1 | 1.05x | 1.18x | 1.23x | 1.29x | 1.41x | 1.57x | 1.62x | 224.5 | 1.50x | 1.77x |
| xstate-main | 4.0 | 1.08x | 1.13x | 1.17x | 1.25x | 1.32x | 1.46x | 1.58x | 158 | 1.44x | 1.76x |
| mikro-orm | 31.9 | 1.07x | 1.12x | 1.17x | 1.25x | 1.34x | 1.43x | 1.55x | 873 | 1.46x | 1.77x |
| sentry | 58.8 | 1.07x | 1.12x | 1.17x | 1.23x | 1.31x | 1.45x | 1.52x | 1119.5 | 1.45x | 1.74x |
| nuxt | 5.8 | 1.07x | 1.16x | 1.20x | 1.31x | 1.35x | 1.50x | 1.49x | 259.5 | 1.40x | 1.59x |
| Compiler-Unions | 2.2 | 1.11x | 1.17x | 1.21x | 1.27x | 1.31x | 1.38x | 1.44x | 61 | 1.40x | 1.62x |
| Compiler | 1.2 | 1.07x | 1.11x | 1.15x | 1.21x | 1.26x | 1.36x | 1.39x | 61 | 1.39x | 1.57x |
| webpack | 7.3 | 1.06x | 1.12x | 1.12x | 1.19x | 1.25x | 1.33x | 1.39x | 278.5 | 1.35x | 1.57x |
| next-packages-next | 11.7 | 1.05x | 1.08x | 1.09x | 1.12x | 1.15x | 1.23x | 1.27x | 417 | 1.24x | 1.42x |
| date-fns | 2.5 | 1.06x | 1.07x | 1.08x | 1.11x | 1.14x | 1.19x | 1.19x | 116 | 1.28x | 1.41x |
| next-root | 9.7 | 1.04x | 1.05x | 1.07x | 1.08x | 1.10x | 1.15x | 1.17x | 315 | 1.26x | 1.43x |
| typeorm | 4.5 | 1.03x | 1.05x | 1.06x | 1.09x | 1.10x | 1.13x | 1.15x | 173 | 1.25x | 1.38x |
| vscode | 57.8 | 1.03x | 1.04x | 1.05x | 1.07x | 1.09x | 1.13x | 1.14x | 1492.5 | 1.17x | 1.26x |
| geometric mean | | 1.11x | 1.19x | 1.26x | 1.37x | 1.45x | 1.61x | 1.68x | | 1.50x | 1.79x |

The large private monorepo on 16 cores: 1.58x the instructions and 1.47x the cycles of one checker at 8 checkers, 2.03x
and 1.86x at 16. An instruction takes no longer at 16 checkers than at 1, so the extra CPU is the repeated work itself,
not cores waiting for each other's memory traffic. Eight one-checker runs at once confirm it:
none took longer than one alone.

By kind of work, from a build that times each kind (8 checkers against 1; share of the extra checker time, and how many
times as often the work ran):

| kind of work | opencode-core | lobehub | mui-docs | cal-diy | t3code-server | vscode |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| structural comparison of types | 22% (3.5x) | 17% (3.0x) | 37% (2.3x) | 30% (2.1x) | 17% (1.9x) | 26% (1.2x) |
| conditional types | 9% (3.7x) | 26% (2.7x) | 9% (4.0x) | 14% (3.1x) | 9% (2.8x) | 6% (1.8x) |
| contextually typed expressions | 18% (3.2x) | 9% (1.6x) | 3% (1.0x) | 12% (1.2x) | 19% (1.4x) | 14% (1.0x) |
| mapped type members | 4% (3.7x) | 3% (3.3x) | 27% (2.8x) | 4% (2.9x) | 5% (2.7x) | 2% (1.5x) |
| type argument inference | 12% (3.6x) | 5% (2.0x) | 1% (1.0x) | 5% (1.3x) | 12% (1.5x) | 9% (1.0x) |
| indexed access types | 8% (3.3x) | 7% (2.3x) | 4% (3.5x) | 6% (2.9x) | 10% (2.7x) | 3% (1.3x) |

What belongs to one file (calls, inference, control flow) repeats little, except in opencode-core. What repeats are the
types of shared declarations. vscode, whose files share few types, repeats almost nothing (check time 10.6 to 12.1 s
over all checkers; opencode-core 2.4 to 8.1 s).

## 7. Gates

- `tsrs_determinism regressions`: 2,800 cases, none failed. The same 140 programs at 1, 2, 3 and 4 checkers and pinned
  to 1, 2 and 3 cores without `--checkers`: 2,380 runs, no output differs from the single-threaded one.
- The 22 projects at 1, 2, 3 and 4 checkers and pinned to 1, 2 and 3 cores: 330 runs, every output is TypeScript
  7.1.2's. So is every output of the 87 small programs, on 16, 8 and 2 cores and in default mode (348 runs).
- With stricter options that report thousands of errors (`noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`,
  unused names and more), at 1, 2, 3 and 4 checkers and pinned to 1 and 2 cores, the 22 projects (153,209 errors) and
  the large private monorepo get TypeScript 7.1.2's errors, with one exception that main has too: from 4 checkers on,
  webpack can get an extra TS6196. It is TypeScript's own bug, which it shows itself on webpack at 32 checkers:
  `checkSourceElement` does not visit a `JSDocOptionalType`, so a name imported with `@import` and used only in
  `{(() => T)=}` counts as unused unless something else resolved that signature first.
- The conformance step of `tsrs_determinism`: 38 runs of 15,854 variants, none failed.
- The table tests in `checkerpool_default_checker_tests.rs` hold the rule, those in `cores_test.rs` (tsrs_core) the
  rounding, the CPU set and nested limits. `recycle_checkers.rs` retires checkers under `--maxMemory` at 1, 2 and 3
  checkers and compares the output with TypeScript's.

## 8. What remains

- A cgroup v1 limit is still rounded down. With 1.5 CPUs that gives 1 checker, which was 12% slower than the old 4 on
  the private monorepo (section 3). `--checkers 2` avoids it.
- A limit that is only on a group above the container's own (`docker run --cgroup-parent`) cannot be seen from inside a
  container with its own cgroup namespace, the default. A checker per core of the machine starts there, as before this
  change; `--checkers` helps there too.
- A container with a CPU request but no limit shows every core of the machine, so it gets a checker per core. On a busy
  16-core machine that left it 4 cores, the large private monorepo took 1.57x the time of 4 checkers with 16, and 1.28x
  with 8. Nothing in the container tells the share; `--checkers` does.
- Machines with more than 16 cores were not measured again.
