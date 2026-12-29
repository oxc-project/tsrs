# Comparing the Vue pipelines

For the V2 comparison of the tsrs SDK and Oxc as parsers for mapper inputs,
see the [parser experiment](PARSER.md).

For a direct comparison of the split compiler with file snapshots and anonymous
pipes, see the [in-memory transport experiment](TRANSPORT.md).

Use Node 24 on Linux with `/proc` and `getconf` available. The content mapper runs
as a subprocess with `--runExternalCode`. Use a trusted checkout.

```sh
cd examples/vue-content-mapper
npm ci
npm run verify:split -- 500
npm run bench -- 6 500 100 2
npm run bench:report
```

The first number after `bench --` is the number of measured repetitions, followed
by even SFC counts. The default is six repetitions at 2, 100 and 500 SFCs.
`bench-results.json` holds per-run measurements. Round zero is the warmup.
Use `npm run bench -- --driver 1 2` to measure the separate `run.mjs --split`
driver including trace capture, output inspection and verification. It retains
Vite while checking and writes `bench-driver.json`.

## What runs

| Mode | Vite input | Input to tsrs | Schedule |
| --- | --- | --- | --- |
| serial | Stock Vue plugin | Stock Vue mapper | Build, then check |
| shared | Combined runtime and check TS | Same combined TS | Build, then check |
| split | Vue runtime TS | Separate check TS from the same transformed tree | Build, then check |
| parallel | Stock Vue plugin | Stock Vue mapper | Start both together |
| overlap | Vue runtime TS | Same check TS as split | Check as snapshots become available |

All five modes skip formatting. The combined control also skips the formatting
projections from the [earlier experiment](https://github.com/oxc-project/tsrs/blob/9a5a3f67036ffc0e84537fd1bf860a5cd877bbff/examples/vue-content-mapper/BENCHMARK.md).
The prototype modes include the cost of writing and reading TS and metadata.
They reject missing or stale snapshots. The overlap benchmark starts tsrs with Vite.
The compiler publishes each component's metadata with an atomic rename after
writing its check TS. A mapper request for an unfinished component waits for the
file in 5 ms intervals. Request ordering can stall other work on that mapper worker.

Every mode uses the same production Vite settings, Oxc minification, source maps,
tsrs CLI, default checker count and strict no-emit configuration. The stock mapper
resolves the TypeScript SDK for script analysis. The example compiler selects the
tsrs SDK. Both use the published packages in the example lockfile.

## Measurement

Each size uses one temporary project. Two SFCs use the original counter. Larger inputs
add distinct, statically imported parent and child pairs with typed props, events,
`v-if`, `v-else`, `v-for`, scoped styles and CSS modules. These synthetic inputs have
repeated structure. They measure full production builds of this shape of Vue code.

Each mode gets one warmup per size. Main warmups also list the checker inputs,
assert the SFC count, reject extra formatting projections and record extended
diagnostics. The five modes rotate through the five positions in the first five
rounds. The next block reverses the order. Each process starts fresh with warm
filesystem caches. Input generation, cleanup and output comparison are outside
the timer. Every main run must match the first stock build byte for byte, including
the JS source map. The optional driver checks stability against its own warmup.

The report uses medians and the observed wall-time range. The serial modes release
Vite before starting the checker. Phase medians need not sum to the total median.
In concurrent modes the total ends when both processes finish. The checker stage
in overlap includes waiting for snapshots. Every 10 ms the parent samples Linux
process statistics for the child sessions, including mapper workers and parser
services. Peak RSS is the maximum simultaneous sum. Shared pages can count more
than once and short spikes can be missed. CPU time sums the latest observed user
and system ticks for each PID. It is approximate and excludes the sampler.

## Measurements on the generated fixtures

Node 24.19.0 on Linux x86-64, Intel Xeon Platinum 8573C, 4 CPU quota and 16 GiB
limit. Each cell gives median wall seconds / peak RSS in MiB across six measured
runs. The stock and prototype builds produced byte-identical output files.
A separate `npm run verify:split -- 500` run matched the stock runtime TS,
check TS, mappings and diagnostic directives on all 500 components.

| SFCs | Stock serial | Combined TS | Split TS | Stock parallel | Split with overlap |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 1.161 / 173 | 1.280 / 214 | 1.312 / 210 | 0.672 / 320 | 0.925 / 335 |
| 100 | 2.502 / 242 | 3.123 / 322 | 2.845 / 322 | 1.797 / 404 | 2.590 / 462 |
| 500 | 6.004 / 432 | 7.289 / 630 | 6.604 / 585 | 4.352 / 743 | 6.045 / 740 |

| 500 SFCs | Vite wall | Vite peak | tsrs wall | tsrs peak | Total CPU |
| --- | ---: | ---: | ---: | ---: | ---: |
| serial | 2.492 s | 432 MiB | 3.438 s | 407 MiB | 10.075 s |
| shared | 6.085 s | 630 MiB | 1.110 s | 226 MiB | 11.605 s |
| split | 5.634 s | 585 MiB | 0.959 s | 202 MiB | 10.450 s |

With 500 SFCs, splitting the outputs reduced median time by 9.4% and peak RSS
by 7.2% compared with combined TS without formatting. It was faster in five
of six rounds. Split wall times spanned 5.83–8.53 seconds. Against serial stock,
the split path took 10.0% longer and used 35.3% more peak RSS. The Vite phase
includes generating check TS and writing snapshots. The later checker phase
benefits from those preparations.

Starting tsrs during the split build reduced median wall time by another 8.5%
and increased peak RSS by 26.5% compared with serial split. Stock parallel
finished faster in every round, with a similar median peak RSS.

All modes loaded 576 files on the 500-SFC diagnostic warmup. Stock and split
both reported 239,173 types and 459,186 instantiations. Combined TS reported
294,612 types and 725,942 instantiations. Check snapshots occupied 4.50 MiB
for split and 5.14 MiB for combined TS. These measurements cover the whole
pipelines, including differences in how they present the template to the mapper.
They do not isolate the cost of a single transform.
