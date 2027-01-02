# Windows: existence probes from directory listings

Measured 2026-12-25 at `53c59aae` on Windows 11, Ryzen 7 7800X3D (8 cores, 16 threads), NTFS, Defender real-time
protection on, warm file cache.

## Question

Where does a one-shot check lose time on Windows? Program construction was 218 of typeorm's 320 ms, and 40% of the
process's CPU time was in the kernel.

A microbenchmark over 6,000 files of typeorm's `node_modules/.pnpm`, microseconds per call and thread:

| call | 1 thread | 8 threads | 16 threads |
| --- | ---: | ---: | ---: |
| `fs::metadata`, file exists | 33 | 67 | 172 |
| `fs::metadata`, file missing | 11 | 82 | 159 |
| `GetFileAttributesW`, file exists | 31 | 61 | 175 |
| `GetFileAttributesW`, file missing | 11 | 84 | 172 |
| `fs::read` | 56 | 100 | 180 |

One thread completes about 30,000 calls per second for files that exist and 90,000 for missing ones. All threads
together level off at about 100,000, which 8 threads already reach, so beyond a few threads only fewer calls help.

Calls per run before the change (temporary counters in `OsFS`):

| project | `file_exists` hit / miss | `directory_exists` hit / miss | realpath | reads | listings |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | 10,518 / 4,909 | 2,860 / 2,053 | 133 | 10,512 | 2,693 |
| webpack | 1,682 / 4,521 | 439 / 600 | 138 | 1,671 | 227 |
| typeorm | 3,671 / 3,896 | 2,195 / 2,456 | 81 | 3,666 | 1,923 |

The listings are the include globs'. They were dropped after config parsing, and the files in them probed again.

## Change

`tsrs_vfs::listingvfs` wraps the system's file system for config parsing and program construction of a one-shot
compilation. The first probe in a directory lists it, a glob's listing is kept, and later probes are answered from it. A
directory missing from its parent's listing is not asked for.

A listing answers only what it proves. These still go to the system: links and junctions, a match in another case
(directories can be case-sensitive), names with `~`, `:` or a trailing dot or space, device names, names outside ASCII
and directories that contain one, directories that cannot be read, and directories above 4,096 entries (globs still read
those).

Like `cachedvfs`, it assumes that inputs do not change while the program is built. The first write through it turns it
off. `--build`, `--watch`, the language server, the API and other platforms do not use it.

## Results

Fat-LTO `--release` builds of `53c59aae` and `3c80eeb6`, `--noEmit --incremental false`, `TSRS_FAST=1`, default
checkers, warm file cache, one warm-up, interleaved pairs, medians of the paired changes.
Cycles are `QueryProcessCycleTime`.

| project | pairs | wall | change | cycles | peak working set |
| --- | ---: | ---: | ---: | ---: | ---: |
| typeorm | 21 | 330 -> 201 ms | **-39.4%** | -18.3% | +0.4% |
| nuxt | 21 | 536 -> 346 ms | **-35.6%** | -13.7% | +1.2% |
| storybook | 21 | 407 -> 270 ms | **-33.9%** | -11.7% | +1.3% |
| date-fns | 21 | 219 -> 151 ms | **-31.3%** | -20.9% | +0.1% |
| cal-diy | 8 | 1,520 -> 1,064 ms | **-29.9%** | -10.7% | -0.3% |
| supabase-studio | 7 | 1,762 -> 1,239 ms | **-29.8%** | -11.0% | +0.3% |
| next-root | 19 | 620 -> 446 ms | **-28.6%** | -12.3% | +1.0% |
| sentry | 5 | 2,578 -> 1,841 ms | **-28.5%** | -9.5% | +0.3% |
| xstate-main | 21 | 270 -> 196 ms | **-27.3%** | -14.1% | +0.6% |
| formbricks-web | 8 | 1,562 -> 1,183 ms | **-24.1%** | -10.6% | +0.1% |
| next-packages-next | 21 | 547 -> 419 ms | **-23.4%** | -10.3% | +0.1% |
| drizzle-orm | 21 | 342 -> 266 ms | **-22.1%** | -8.8% | +0.6% |
| webpack | 21 | 294 -> 246 ms | **-16.1%** | -7.6% | 0.0% |
| lobehub | 5 | 7,317 -> 6,275 ms | **-15.0%** | -4.8% | +0.1% |
| mui-docs | 6 | 2,076 -> 1,787 ms | **-13.8%** | -7.7% | +0.4% |
| playwright | 21 | 250 -> 218 ms | **-12.3%** | -7.5% | -0.3% |
| vscode | 7 | 1,630 -> 1,511 ms | **-7.3%** | -4.6% | 0.0% |
| t3code-server | 9 | 1,213 -> 1,122 ms | **-7.1%** | -3.1% | -0.1% |
| opencode-core | 7 | 1,693 -> 1,583 ms | **-6.5%** | -1.7% | +0.4% |
| mikro-orm | 10 | 1,065 -> 1,025 ms | **-3.9%** | -1.2% | 0.0% |
| Compiler-Unions | 21 | 111 -> 111 ms | +0.3% | -0.4% | +0.1% |
| Compiler | 21 | 77 -> 77 ms | +0.7% | -1.1% | +0.2% |

Every pair was faster on every project but the two Compiler ones, which read few files and are noise. drizzle-orm was
installed with shorter pnpm store paths and mui-docs without its Node version check.

Retired instructions with `--singleThreaded`, one run per build, from the `InstructionRetired` counter at context
switches (`xperf -pmc InstructionRetired,TotalCycles CSWITCH strict`, which needs administrator rights):

| project | instructions (billions) | change |
| --- | ---: | ---: |
| date-fns | 5.67 -> 4.41 | **-22.1%** |
| typeorm | 9.26 -> 7.41 | **-20.0%** |
| nuxt | 14.59 -> 11.97 | **-18.0%** |
| xstate-main | 7.62 -> 6.66 | **-12.7%** |
| webpack | 11.12 -> 10.33 | **-7.2%** |
| Compiler | 1.67 -> 1.66 | -0.4% |

Cold file cache: the system file cache and the standby list were cleared before every run, 5 pairs, every pair faster.
Some projects ran hardly slower than warm, so the clearing may be incomplete and a first run after a reboot may differ.

| project | wall | change |
| --- | ---: | ---: |
| typeorm | 372 -> 270 ms | **-25.9%** |
| nuxt | 558 -> 426 ms | **-23.8%** |
| sentry | 2,611 -> 2,020 ms | **-22.8%** |
| cal-diy | 1,521 -> 1,180 ms | **-21.9%** |
| xstate-main | 320 -> 252 ms | **-21.0%** |
| date-fns | 302 -> 248 ms | **-16.9%** |
| webpack | 331 -> 313 ms | **-5.5%** |
| vscode | 1,728 -> 1,632 ms | **-5.3%** |
| mikro-orm | 1,116 -> 1,076 ms | **-3.8%** |

Earlier runs of the same change: with `--singleThreaded` (7 pairs) typeorm -15.9% wall and -15.8% cycles, webpack -6.9%
and -6.9%; Hyperfine 2.0.0 on typeorm, 25 runs, 353.6 +- 4.7 -> 208.3 +- 5.1 ms.

Exactness: diagnostics are byte-identical in every run on all 22 projects. So are `--traceResolution` on vscode, webpack
and typeorm (1.3 million lines) and typeorm's 9,843 emitted files with `--declaration --incremental`. 391,050 probes in
`node_modules` trees, fixtures and the Store app aliases gave the operating system's answers.

On typeorm, 79 existence probes still reach the system, and probes read 265 directories that no glob had listed.

Not measured: Defender off, Windows on arm64.

## Follow-up: real paths from their directory's

Measured 2026-12-25 on the same machine. Checking sentry resolved 6,278 real paths in 2,047 directories, one call each.

When a listing that was already read shows a name as a file or directory, spelled exactly like that and not a link, its
real path is its directory's real path and the name. `listingvfs` resolves each directory once and answers the rest.
Links, junctions, names in another case and names in directories that were not read still go to the system.

| project | `realpath` calls | sent to the system |
| --- | ---: | ---: |
| sentry | 6,278 | 1,262 |
| nuxt | 1,340 | 1,092 |
| mui-docs | 323 | 236 |
| vscode | 132 | 10 |
| webpack | 129 | 13 |
| date-fns | 105 | 83 |
| typeorm | 60 | 57 |

(The counting runs of sentry and mui-docs were stopped after 60 s, while checking.)

Same build settings and method as above, warm file cache:

| project | pairs | wall | change | pairs faster | cycles | peak working set |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| sentry | 11 | 1,882 -> 1,801 ms | **-4.5%** | 11 | -3.2% | -0.1% |
| mui-docs | 12 | 1,799 -> 1,771 ms | -1.5% | 11 | -1.0% | -0.3% |
| date-fns | 31 | 151 -> 149 ms | -1.3% | 21 | -0.7% | +0.2% |
| lobehub | 5 | 6,298 -> 6,284 ms | -0.2% | 3 | +0.6% | +0.1% |
| typeorm | 31 | 202 -> 201 ms | -0.1% | 17 | -0.1% | -0.1% |
| nuxt | 31 | 346 -> 347 ms | +0.4% | 15 | -1.4% | +0.4% |
| webpack | 31 | 247 -> 247 ms | +0.4% | 12 | -0.4% | -0.4% |
| vscode | 14 | 1,511 -> 1,520 ms | +0.5% | 3 | +0.7% | 0.0% |

Only sentry is a clear gain. vscode stayed 0.2 to 0.5% slower in 40 more pairs, but that is the build, not the change:
switched off and on inside one binary the change measures -0.3% (faster in 33 of 50 pairs), while two builds that both
run without it differ by 1.2% (40 pairs). Differences of about 1% between two builds say nothing here.

Exactness: diagnostics are byte-identical on all eight projects, and 401,046 real paths in three `node_modules` trees
are the operating system's. The one deviation: Windows returns the path as given for a file it cannot open, such as a Store
app alias, and the listing gives its real path.

Not measured: retired instructions, the other catalog projects, a cold file cache.

## Measured and rejected

- `GetFileAttributesW` instead of `fs::metadata` for probes: no faster (first table).
- Faulting memory in ahead of use: with 16 threads, touching fresh pages costs 1.0 us per page and thread,
  `PrefetchVirtualMemory` 3.0 and `VirtualLock` 9.9.
- `FIND_FIRST_EX_LARGE_FETCH` for listings: 3,000 directories took 30.8 ms without and 29.1 ms with it on 16 threads,
  107.6 and 114.4 ms on one.
