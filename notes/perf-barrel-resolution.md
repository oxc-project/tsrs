# Resolve a barrel file's imports in parallel

Measured 2026-12-25 against `74f400a1` on a 10-core Apple M4 (macOS). Goal: less wall time before checking starts.

## Finding

The parallel parse + resolve phase is most of a load (mui-docs: 0.27 of 0.29 s). A samply profile of
`--listFilesOnly` on mui-docs, bucketed into busy cores per 10 ms, showed about 120 ms (slowed by the profiler) with one
busy core, all of it `stat` calls of module resolution. One worker was resolving the 10,750 re-exports of
`packages/mui-icons-material/lib/index.mjs` in sequence. The files behind them are queued only once the whole file is
resolved, so the other workers had nothing to do.

## Change

`prefetch_resolutions` (fileloader.rs) resolves the imports of a file with at least 512 of them in chunks of 32 on the
worker pool it already runs on, and merges the results in import order. Smaller files keep the sequential loop. Each
chunk enters the program's loader region. Resolution traces and single-threaded loads never get here.

A threshold of 128 was tried first: webpack (largest files: about 295 imports) loaded about 1 ms slower in 9 of 11 pairs
of a non-LTO screen. With 512 that is gone.

## Numbers

Fat-LTO release builds with the same settings, interleaved pairs after a warm-up, default checkers, medians. The change
column is the median of the paired changes.

| mui-docs | base | new | change | pairs faster |
| --- | ---: | ---: | ---: | ---: |
| load (`--listFilesOnly`), 15 pairs | 329.5 ms | 292.0 ms | -11.0% | 13 of 15 |
| load, second batch, 9 pairs | 338.8 ms | 293.2 ms | -13.3% | 9 of 9 |
| full `--noEmit` check, 11 pairs | 1137.0 ms | 1096.7 ms | -3.7% | 11 of 11 |
| full check, second batch, 5 pairs | 1190.5 ms | 1147.3 ms | -2.1% | 4 of 5 |

- mui-docs instructions: +0.02% to +0.22% in the two 11/15-pair series, -0.09% single-threaded. Peak RSS of the full
  check -0.3% to -0.6%. System time rises by 0.1-0.2 s, because the probes now contend with each other.
- The 20 prepared catalog projects, load only (9 pairs): the other 19 are within -2.8% to +1.9% wall, which is noise
  (mikro-orm's +1.9% is 0.5 ms). Instructions -0.57% to +0.02%, peak RSS -0.27% to -1.15%.
- Full check (5 pairs): the other 19 are within -1.5% to +1.9% wall. lobehub is the largest in absolute terms
  (+1.4%, 2 of 5 pairs faster, +0.5% instructions); its load alone does not change (+0.01%).
- `Compiler` and `Compiler-Unions` were not prepared on this machine and were not measured. Nor was Linux.

Diagnostics and `--listFilesOnly --explainFiles` output are byte-identical on mui-docs, lobehub, formbricks-web,
supabase-studio, t3code-server, cal-diy, nuxt and sentry. `a_barrel_file_loads_the_same_in_parallel` (tsrs_compiler)
compares a parallel load with the single-threaded one.

## Tried, not landed: a cap on concurrent file reads

On macOS `open` gets slower past about 4 threads: opening and reading mui-docs' 16.7k cached files takes 115 ms wall and
0.44 s system time on 4 threads, 164 ms and 1.39 s on 10. A semaphore around `read_file` (caps of 1, 2, 3, 4, 6 and 8)
cut mui-docs' system time by a third at 4 permits, but no cap made any of mui-docs, cal-diy, vscode or webpack load
measurably faster, and caps of 1 and 2 were much slower: a worker waiting for a permit does not parse.
