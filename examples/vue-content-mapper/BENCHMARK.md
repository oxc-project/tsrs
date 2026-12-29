# Comparing the Vue pipelines

From `examples/vue-content-mapper` in a trusted checkout, use Node 24 on Linux with
`/proc` and `getconf` available. The content mapper runs as an external process.

```sh
npm ci
npm run bench -- 6 500 100 2
npm run bench:report
npm run bench -- --driver 6 500 100 2
npm run bench:report -- bench-driver.json
```

The first number is the number of measured repetitions, followed by even SFC counts.
The default is six repetitions at 2, 100 and 500 SFCs. Raw samples are written to
`bench-results.json` and the separate driver run to `bench-driver.json`. Round zero
is a warmup. Each invocation replaces its own results file.

## Workloads

- **serial** runs Vite with the stock Vue plugin followed by tsrs with the stock Vue mapper.
- **shared** runs Vite with the example compiler followed by tsrs reading that build's
  prepared snapshots. Writing and reading the TS modules, mappings and formatting projections
  are included. Missing or stale snapshots fail the run.
- **parallel** starts the stock build and stock type check together. Wall time ends when both
  finish. The prototype currently needs a finished build to start checking.
- **driver** measures the original `node run.mjs` command separately. It keeps the Vite process
  and output alive while checking, captures mapper debug messages and compares the inputs.
  Use it to understand the example as shipped. It has no isolated stage timings.

All three main modes use the same production Vite settings, Oxc minification, source maps,
tsrs CLI, default checker count and strict no-emit configuration. The stock mapper resolves
the TypeScript SDK for script parsing. The example compiler selects the tsrs SDK. Both use
the published packages in the example lockfile.

Each size uses one temporary project. Two SFCs use the original counter. Larger inputs
add distinct, statically imported parent and child pairs with typed props, events,
`v-if`, `v-else`, `v-for`, scoped styles and CSS modules. These have repeated structure.
They measure scaling on this particular shape of Vue code.

## Measurement

Each pipeline gets one warmup per size. The main warmups also list the checker inputs,
assert the SFC count and record extended diagnostics. Six timed rounds exercise all six
orders of the three modes. Each process starts fresh with warm filesystem caches.
Input generation, cleanup and output comparison are outside the timer. Every main run
must match the first stock build byte for byte, including the JS source map. The driver
run checks output stability against its own warmup.

The report uses medians and the observed wall-time range. The serial modes release the
Vite process before starting the checker. Phase medians need not sum to the total median.
Every 10 ms the parent samples Linux process statistics for the child sessions, including
mapper workers and parser services. Peak RSS is the maximum simultaneous sum. Shared pages
can count more than once and short spikes can be missed. CPU time sums the latest observed
user and system ticks for each PID. It is approximate and excludes the sampler.

## Example measurements

The compiler and bridge at `aac3616` ran on Linux x86-64, an Intel Xeon Platinum
8573C with a 4 CPU quota and a 16 GiB limit, using Node 24.19.0 and tsrs 7.1.0.
These are medians across six measured runs. Each cell gives wall time in seconds
and sampled peak RSS in MiB. The stock and shared runs produced byte-identical assets.

| SFCs | Stock serial | Shared TS | Stock parallel |
| ---: | ---: | ---: | ---: |
| 2 | 1.294 / 174 | 1.418 / 212 | 0.776 / 298 |
| 100 | 2.449 / 244 | 2.833 / 320 | 1.638 / 403 |
| 500 | 6.292 / 442 | 6.997 / 633 | 4.108 / 739 |

At 500 SFCs the shared pipeline took 11.2% longer than serial stock, with 43.2%
higher peak RSS. Its sampled CPU time rose from 10.37 to 11.28 CPU seconds.
Against parallel stock it took 70.3% longer and used 14.3% less peak RSS. Stock
serial wall times ranged from 5.83 to 7.03 seconds and shared wall times from
6.45 to 8.37 seconds. Shared was slower in five of the six paired rounds.

| 500 SFCs | Vite wall time | Vite peak RSS | tsrs wall time | tsrs peak RSS |
| --- | ---: | ---: | ---: | ---: |
| Stock serial | 2.592 s | 442 MiB | 3.600 s | 413 MiB |
| Shared TS | 6.026 s | 633 MiB | 0.980 s | 230 MiB |

The Vite stage now generates checks and mappings, writes 5.28 MiB of snapshots
and passes larger modules through Oxc. The following tsrs stage reads those
snapshots. The shorter checker stage includes work that moved earlier in the
pipeline. In the diagnostic warmup the program grew from 576 to 1,076 files
with formatting projections enabled. This benchmark measures their combined
cost and does not isolate the contribution of any individual change.

For context, a separate six-run measurement of the example's original driver
at 500 SFCs took a median 7.952 seconds and peaked at 753 MiB. That measurement
includes the trace, verification and overlapping lifetimes of the build and
checker processes. It ran after the interleaved comparison.
