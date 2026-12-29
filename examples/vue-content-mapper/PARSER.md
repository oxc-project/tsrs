# Parsing Vue mapper inputs with Oxc

This opt-in experiment extends the [in-memory split compiler](TRANSPORT.md).
Both paths share one Vue template transform, produce separate runtime TS and
check TS and use the full tsrs type checker. Neither path requests formatting.

Use Linux and Node 24 from a trusted checkout. The tsrs CLI uses
`--runExternalCode` to launch the local mapper.

```sh
cd examples/vue-content-mapper
npm ci
npm run check:oxc
npm run build:oxc
npm run build:oxc:overlap
npm run verify:oxc -- 500
npm run bench:parser -- 8 500 100 2
npm run bench:report -- bench-parser.json
```

The two builds let Vite write the final bundle while checking can still fail.
Check the exit status before using the output. The check command disables
Vite writes. Check modules and mappings travel over anonymous pipes in every
mode.

## Parser boundary

| Schedule | Original V2 parser | Oxc parser |
| --- | --- | --- |
| Build, then start tsrs | `memory` | `oxc` |
| Start Vite and tsrs together | `stream` | `oxc-stream` |

The pinned Vue mapper normally uses the tsrs SDK's `createSourceFile` for
setup scripts and `createSourceFiles` for batches of TypeScript fragments
derived from the template. It starts a separate `tsrs --api` process to
parse them. Oxc handles both entry points in the Vite process. An independent
`strace -f -e trace=execve` run on the example showed the parser service
only under the original parser. Both paths ran the actual tsrs checker.

`oxc-ast.mjs` adapts Oxc's ESTree nodes to the subset of the pinned
`tsrs/ast` JS interface used here. It uses the SDK's node objects, visitors,
kind guards and trivia utilities. The adapter sets UTF-16 ranges including
leading trivia and links children to parents. Vue's analysis and check-code
generation still run. The runtime Vue compiler and the checker still parse
their own inputs. This experiment does not share the script AST with them.

The adapter covers the benchmark's TypeScript setup blocks, imports, simple
typed declarations and props, literals, calls, property access, operators
and loop bindings. It has no parser fallback. Unsupported node kinds throw.
The mapper synthesizes `const [item]` to analyze loop bindings. Only for
such snippets does the adapter accept Oxc's recoverable missing-initializer
diagnostic. The prototype targets valid SFCs. Editor error recovery, functions,
general destructuring, optional chaining, TSX and many type constructs
are outside this subset.

## Benchmark

`bench:parser` uses the same generated Vue projects, coordinator, tsrs CLI,
strict type checking, sourcemaps and Oxc minification across the four modes.
The benchmark compares every asset with the original serial build byte for
byte. Warmups check SFC counts, type and instantiation counts and report the
number of script and template inputs parsed by Oxc. Separately, `verify:oxc`
compares actual tsrs replies with the stock Vue mapper, including check TS,
mappings and diagnostic directives. `npm test` compares five errors and their
locations with the original TypeScript compiler and stock mapper.

One warmup per mode precedes eight measured rounds per size. The order rotates
through all positions, then reverses. Each run starts fresh processes with
warm filesystem caches. The elapsed time covers coordinator startup through
completion of both Vite and tsrs. Vite includes parser startup, AST adaptation
and mapper code generation. Peak RSS is the highest simultaneous sum across
the session including the coordinator, children and any parser service,
sampled every 10 ms from Linux `/proc`. Shared pages can be counted twice and
short spikes can be missed. CPU time is estimated from process ticks. Input
generation, output comparison and cleanup are outside the timed runs.

## Local results

For 500 SFCs, changing the parser reduced the median serial Vite phase by
617 ms, while the later tsrs phase changed by just 12 ms. Both schedules
finished faster in seven of eight paired rounds. The overlapped Oxc run
gave the lowest median time at this size, with a 153 MiB higher peak RSS
than serial Oxc. With two SFCs each parser won four rounds per schedule.

These results include eliminating the separate parser service and paying
for AST adaptation in JS. They cover this repeated component structure
and do not isolate the speed of the native parser implementations.

Node 24.19.0 on Linux x86-64, Intel Xeon Platinum 8573C, four CPU quota and
16 GiB memory limit. The inputs are the same generated parent/child pairs
as the split experiment. The values are medians, with the full range shown
for elapsed time. Phase times overlap when Vite and tsrs start together.
In those modes checking includes waiting for the build.

| SFCs | Mode | Wall (s) | Range (s) | Peak RSS (MiB) | CPU (s) | Vite (s) | tsrs (s) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | memory | 6.111 | 5.61–8.84 | 627.1 | 9.990 | 5.169 | 0.857 |
| 500 | oxc | 5.499 | 5.16–6.47 | 604.8 | 9.210 | 4.552 | 0.845 |
| 500 | stream | 6.117 | 5.51–6.78 | 773.6 | 11.330 | 6.059 | 5.750 |
| 500 | oxc-stream | 5.058 | 4.70–7.08 | 758.0 | 9.915 | 4.946 | 4.629 |
| 100 | memory | 2.953 | 2.60–3.31 | 345.9 | 4.460 | 2.313 | 0.589 |
| 100 | oxc | 2.599 | 2.27–2.80 | 333.7 | 4.155 | 1.898 | 0.567 |
| 100 | stream | 2.181 | 1.95–2.44 | 492.9 | 4.290 | 2.111 | 2.122 |
| 100 | oxc-stream | 2.091 | 1.87–3.25 | 482.6 | 4.265 | 2.026 | 1.937 |
| 2 | memory | 1.343 | 1.17–1.88 | 238.5 | 1.770 | 0.834 | 0.430 |
| 2 | oxc | 1.374 | 1.21–1.61 | 226.4 | 1.765 | 0.878 | 0.438 |
| 2 | stream | 1.048 | 0.94–1.17 | 360.8 | 1.900 | 0.977 | 0.986 |
| 2 | oxc-stream | 1.022 | 0.87–1.31 | 348.5 | 1.985 | 0.955 | 0.963 |

Changes relative to the tsrs parser under the same schedule. Negative values mean lower
time or memory. Percentages compare the two medians. The paired column takes
the median of the eight within-round differences in milliseconds.

| SFCs | Schedule | Wall | Peak RSS | Paired (ms) | Faster rounds for Oxc |
| ---: | --- | ---: | ---: | ---: | ---: |
| 500 | Serial | -10.0% | -3.6% | -484 | 7/8 |
| 500 | Overlapped | -17.3% | -2.0% | -918 | 7/8 |
| 100 | Serial | -12.0% | -3.5% | -367 | 7/8 |
| 100 | Overlapped | -4.1% | -2.1% | -168 | 6/8 |
| 2 | Serial | +2.3% | -5.1% | +9 | 4/8 |
| 2 | Overlapped | -2.5% | -3.4% | -19 | 4/8 |

At 500 SFCs the Oxc adapter handled 500 scripts and 2,246 template snippets.
All four warmups reported 576 files, 239,173 types and 459,186 instantiations.
Both Oxc schedules matched the stock mapper on all 500 components in the
separate verification run.
