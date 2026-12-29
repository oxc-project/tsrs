# macOS: existence probes answered from the include globs' listings

Measured 2026-12-29 at `33ef39ac` on an Apple M4 (10 cores), APFS, warm file cache. Instructions are `/usr/bin/time -l`
"instructions retired", which on macOS include the kernel.

## Question

System calls are the largest self costs of the smaller catalog projects (`read` 8-16% of CPU time, `open` 2-9%). Which
of them ask for something that is already known?

Instructions per call, from microbenchmarks over the projects' own files:

| call | instructions |
| --- | ---: |
| `open` + `close` | 140,000-200,000 |
| `stat`, file missing | 14,000 |
| `stat`, file exists | 20,000 |
| `read_dir` of a small directory | 255,000, and about 8,300 per entry |

An interposed library logged every call. The include globs list the source directories; module resolution and the root
file lookups then ask for names in the same directories one by one (`package.json` in each directory, every root file):

| project | `stat` calls | in a directory a glob had listed |
| --- | ---: | ---: |
| typeorm | 11,674 | 9,131 |
| date-fns | 7,870 | 4,690 |
| webpack | 6,838 | 3,950 |
| drizzle-orm | 7,643 | 1,351 |
| xstate-main | 7,295 | 587 |

## Change

`listingvfs::remembering`: the file system of notes/perf-windows-directory-listings.md, but it never reads a directory
for a probe. It keeps what `get_accessible_entries` read and answers probes in those directories, under the same rules
(links, other cases, names outside ASCII and so on go to the system; off for `--build`, `--watch`, the language server
and the API, and from the first write).

A Unix directory can be readable but not searchable: its names are listed, but `stat` fails. An absent name is absent
either way. Before a listed name counts as existing, one probe in the directory must have succeeded or a directory
below it must have been read. Without this, such a directory turned a TS6053 into a TS2307. The rule costs about 1,000
`stat` calls on date-fns and typeorm, a quarter of the gain.

## Results

Fat-LTO `--release` builds, `--noEmit --incremental false`, interleaved runs, medians. The ranges of base and change do
not overlap for these four projects with one thread in default mode.

| project | one thread | one thread, `--fast` | default checkers | peak RSS, default checkers |
| --- | ---: | ---: | ---: | ---: |
| typeorm | 6.765 -> 6.663 G (**-1.52%**) | -1.62% | -1.33% | +0.34% |
| date-fns | 3.838 -> 3.797 G (**-1.08%**) | -1.14% | -0.81% | +0.55% |
| webpack | 9.055 -> 9.022 G (**-0.36%**) | -0.40% | -0.29% | +0.26% |
| vscode | 69.790 -> 69.587 G (**-0.29%**) | not measured | -0.25% | +0.11% |

Within noise: xstate-main +0.06%, drizzle-orm -0.04%, Compiler -0.02%, Compiler-Unions +0.01%. The kept listings take
about 1 MiB (peak RSS with one thread: at most +0.8%, date-fns). Wall time with one thread fell by 9 of 495 ms on typeorm
and 3 of 258 ms on date-fns; elsewhere it did not move measurably.

Diagnostics and `--traceResolution` output are identical on all 22 catalog projects (one thread, rebased on `04041d98`),
and so are typeorm's 9,843 emitted files with `--declaration --incremental`.

Not measured: instructions and memory on the other 14 catalog projects, a cold file cache, and Linux, where this stays
off.

## Measured and rejected

- Listing a directory after its Nth probe, for the `node_modules` directories that get many (simulated on the recorded
  calls with the costs above, N from 1 to 24): at best -6 M instructions on date-fns and -3 M on typeorm, a loss at every
  N on xstate-main and webpack. `read_dir` costs as much as 13 to 18 probes before its first entry.
- Reading files without `fs::read`'s `fstat`, `lseek` and end-of-file `read` (a reused buffer, then an exact copy): 10 M
  instructions on xstate-main's files and 13 M on date-fns's (0.2-0.3% of the check) in a microbenchmark. Not built;
  `open` is most of the cost of reading a small file.
