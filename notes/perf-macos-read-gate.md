# Fewer concurrent file reads on macOS, without waiting

Measured 2026-12-26 against `91359a19` on a 10-core Apple M4 (macOS). Goal: less wall time before checking starts.

## Finding

A microbenchmark that opens, reads and closes the cached files of a program (two rounds, the second timed):

| files | 1 thread | 4 threads | 10 threads |
| --- | ---: | ---: | ---: |
| mui-docs, 16,766 | 210 ms | 84 ms | 171 ms |
| cal-diy, 10,173 | 125 ms | 52 ms | 110 ms |
| vscode, 10,427 | 143 ms | 56 ms | 117 ms |

`open` and `close` alone take almost all of it. In mui-docs' load the ten workers spent 2.8 thread-seconds in reads.

notes/perf-barrel-resolution.md tried a semaphore around `read_file`: less system time, but no faster load, because a worker
that waits for a permit does not parse. What is different here is that nobody waits.

## Change

`ReadGate` (`crates/tsrs_compiler/src/readgate.rs`) lets three workers read at once. A worker that finds three reading leaves
its file in a queue and takes other work. A reader goes on with the queued files, hands the parsing of each to the pool, and
parses the last one itself.

Only files found by the walk ahead go through it, only on macOS, and only while more than 512 of them are waiting to be
loaded, as below a barrel file. Without that condition small projects loaded about 1 ms (1-3%) slower.

Only the plain command-line check uses it: `--watch`, `--build`, the linter and the language server have compiler hosts of their
own, which cache or place parsed files themselves and do not offer `reads_apart`.

## Numbers

Fat-LTO release builds with the same settings, interleaved pairs after a warm-up, default checkers.

| mui-docs | base | new | median paired change | pairs faster |
| --- | ---: | ---: | ---: | ---: |
| load (`--listFilesOnly`) | 263.8 ms | 234.7 ms | -11.5% | 20 of 21 |
| load, second batch | 266.9 ms | 239.3 ms | -9.6% | 11 of 11 |
| full check | 1061.8 ms | 1045.7 ms | -1.8% | 30 of 41 |
| full check, `--fast` | 1033.6 ms | 1019.1 ms | -1.6% | 28 of 31 |

- A first batch of 15 pairs of the full check gave -0.5% (8 of 15), so the gain there needs many pairs to show.
- The other 21 catalog projects, load only (11 pairs): -0.8% to +3.2%, at most 0.8 ms where it is above 1%, except
  formbricks-web (+1.0%, 2 ms, 3 of 11 pairs faster).
- Single-threaded instructions +0.13% on mui-docs and within 0.07% on three others; peak RSS -0.30% to +0.12%.

Output is byte-identical on all 22 projects, for the full check and for `--listFilesOnly --explainFiles` (four runs each).

## Tried, not landed

- 2, 4 and 6 readers: mui-docs' load -0.8%, -8.8% and -3.1% where 3 gave -9.9%.
- Root files through the gate too: vscode, formbricks-web and sentry loaded about 1% slower with 3 readers.
- `openat` relative to an open directory: 7% slower than `open` with one thread, 24% with ten (mui-docs). Reading without the
  second `read` that finds the end of the file: no change.
