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

All threads together complete about 100,000 calls per second, however many there are. Only fewer calls help.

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

Fat-LTO `--release` builds, `--noEmit --incremental false`, `TSRS_FAST=1`, one warm-up, interleaved pairs, medians
of the paired changes. Windows gives an unprivileged process no retired-instruction counts, so the table has process
cycles (`QueryProcessCycleTime`) instead.

| project | pairs | wall | change | cycles | peak working set |
| --- | ---: | ---: | ---: | ---: | ---: |
| typeorm | 21 | 351 -> 206 ms | **-41.4%** | -19.9% | +0.4% |
| webpack | 21 | 301 -> 254 ms | **-16.1%** | -8.1% | -0.2% |
| vscode | 9 | 1,649 -> 1,541 ms | **-6.6%** | -2.7% | +0.1% |
| Compiler | 21 | 98 -> 103 ms | +0.4% (8 of 21 lower) | 0.0% | +0.2% |
| Compiler-Unions | 21 | 144 -> 144 ms | -1.1% (13 of 21 lower) | +3.4% (9 of 21 lower) | 0.0% |

Every pair was faster on the first three projects. The two Compiler projects read few files and are noise. With
`--singleThreaded` (7 pairs): typeorm -15.9% wall and -15.8% cycles, webpack -6.9% and -6.9%. Hyperfine 2.0.0 on typeorm,
25 runs: 353.6 +- 4.7 -> 208.3 +- 5.1 ms.

Exactness: diagnostics are byte-identical in every run. So are `--traceResolution` on vscode, webpack and typeorm
(1.3 million lines) and typeorm's 9,843 emitted files with `--declaration --incremental`.

Not measured: the other catalog projects, a cold file cache, Defender off, Windows on arm64.

## Measured and rejected

- `GetFileAttributesW` instead of `fs::metadata` for probes: no faster (first table).
- Faulting memory in ahead of use: with 16 threads, touching fresh pages costs 1.0 us per page and thread,
  `PrefetchVirtualMemory` 3.0 and `VirtualLock` 9.9.
