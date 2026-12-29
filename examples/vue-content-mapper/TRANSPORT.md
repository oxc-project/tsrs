# Passing Vue check modules in memory

Use Node 24 on Linux, from a trusted copy of the example. The checker launches
the content mapper with `--runExternalCode`.

```sh
cd examples/vue-content-mapper
npm ci
npm run check:memory
npm run build:memory
npm run build:memory:overlap
npm run verify:memory -- 500
npm run bench:memory -- 8 500 100 2
npm run bench:report -- bench-transport.json
```

The two memory builds write final Vite assets to `dist/`. Like the existing
benchmark they let Vite write as soon as the build finishes. Check the exit
status before using the bundle. A type error can leave the assets in place.
Use `check:memory` for a run with Vite writes disabled.

## What changes

The [split compiler](EXPERIMENT.md#separate-runtime-and-check-outputs) still
transforms each template once, generates runtime TS for Vite and emits a
different TS module with mappings for the checker. Formatting is off. The
scheduling and transport choices for this experiment are independent.

| Schedule | V2 files | In memory |
| --- | --- | --- |
| Vite exits before tsrs starts | `split` writes TS and JSON per component | `memory` buffers frames in the coordinator |
| Vite and tsrs start together | `overlap` polls for atomic metadata publication every 5 ms | `stream` forwards frames as they arrive |

`transport.mjs` connects the Vite process to the mapper via anonymous pipes.
The build writes a length-prefixed UTF-8 JSON object for each component. It
includes the absolute filename, original source and mapper result. The
coordinator forwards the bytes to descriptor 3 of the **native** tsrs process,
which passes it on to the mapper. This bypasses the npm wrapper that closes
extra descriptors. The standard tsrs-to-mapper protocol still uses stdin and
stdout. No tsrs source changes are needed.

`bridge/pipe.mjs` reads records until the requested file arrives. It saves
out-of-order entries, checks the source for an exact match and discards each
entry on use. A missing entry or source mismatch fails the check. This path
does not probe a snapshot directory or fall back to a second transform.
Serialization, process boundaries and copying still cost time. A request for
the last component can require buffering nearly the whole stream.

This is a one-shot build of one project with one mapper process. Both controls
and candidates use the pinned mapper's worker flag to avoid splitting a single
stream between readers. The tsrs checker count stays at its default. Every SFC
checked must be reachable by Vite. The prototype assumes one request per file
and caps each JSON record at 128 MiB. Descriptor inheritance has been verified
on Linux with the locked npm packages. Editor updates, watch mode and other
platforms are outside this experiment.

## Comparison

The first benchmark argument gives the measured round count. The remaining
arguments give even SFC counts. The sampler writes `bench-transport.json`
outside the measured pipeline. The original [five-way benchmark](BENCHMARK.md)
is still available. Compare the four modes within this run since they all
include the same extra Node coordinator and launch the same native binary.

Each mode gets a warmup and eight measured runs per fixture. Rotating the
order and reversing the second block puts each mode in each position twice.
The timer includes the coordinator, Vite, tsrs, the mapper and parser services.
Every 10 ms the Linux sampler sums RSS across that session and retains the
maximum. Shared pages can count more than once. CPU time is estimated from
observed process ticks. Short-lived processes and brief peaks may be missed.
Both transports use warm filesystem caches. Input generation, cleanup and
byte comparisons are outside the timer.

Every build must match the file control byte for byte, including the JS map.
Warmups list the checker inputs and reject supplemental TS. For a separate
correctness check, `verify:memory` captures the actual tsrs mapper replies
and compares both memory modes with the stock mapper, including mappings
and diagnostic directives. `npm test` also compares five intentional errors
and their positions with TypeScript and the stock Vue mapper.


## Local results

Node 24.19.0 on Linux x86-64, Intel Xeon Platinum 8573C, four CPU quota and
16 GiB memory limit. The inputs are the same generated parent/child pairs
as the split experiment. The values are medians, with the full range shown
for elapsed time. Phase times overlap when Vite and tsrs start together.
In those modes checking includes waiting for the build.

| SFCs | Mode | Wall (s) | Range (s) | Peak RSS (MiB) | CPU (s) | Vite (s) | tsrs (s) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | split | 8.430 | 7.46–10.70 | 607.1 | 12.580 | 7.265 | 1.052 |
| 500 | memory | 8.128 | 6.47–9.47 | 628.0 | 12.955 | 6.852 | 1.158 |
| 500 | overlap | 7.417 | 6.51–10.12 | 778.8 | 13.320 | 7.314 | 6.997 |
| 500 | stream | 7.319 | 6.33–9.13 | 791.9 | 13.555 | 7.157 | 6.957 |
| 100 | split | 3.295 | 2.81–3.92 | 350.3 | 4.955 | 2.594 | 0.596 |
| 100 | memory | 3.100 | 2.77–4.26 | 345.6 | 4.790 | 2.344 | 0.685 |
| 100 | overlap | 2.857 | 2.29–4.20 | 491.7 | 5.425 | 2.789 | 2.724 |
| 100 | stream | 3.136 | 2.31–3.82 | 488.4 | 5.700 | 2.988 | 2.949 |
| 2 | split | 1.570 | 1.36–2.12 | 240.6 | 2.145 | 0.980 | 0.524 |
| 2 | memory | 1.830 | 1.47–2.20 | 237.8 | 2.365 | 1.192 | 0.527 |
| 2 | overlap | 1.232 | 1.06–1.44 | 359.3 | 2.410 | 1.125 | 1.152 |
| 2 | stream | 1.378 | 1.16–1.75 | 361.5 | 2.665 | 1.270 | 1.281 |

Changes relative to files under the same schedule. Negative values mean lower
time or memory. Percentages compare the two medians. The paired column takes
the median of the eight within-round differences in milliseconds.

| SFCs | Schedule | Wall | Peak RSS | Paired (ms) | Faster rounds for pipes |
| ---: | --- | ---: | ---: | ---: | ---: |
| 500 | Serial | -3.6% | +3.4% | -677 | 5/8 |
| 500 | Overlapped | -1.3% | +1.7% | -239 | 4/8 |
| 100 | Serial | -5.9% | -1.3% | -36 | 5/8 |
| 100 | Overlapped | +9.7% | -0.7% | +295 | 1/8 |
| 2 | Serial | +16.6% | -1.2% | +200 | 2/8 |
| 2 | Overlapped | +11.8% | +0.6% | +169 | 2/8 |

At 500 SFCs the file control produced 1,000 intermediate files totaling
4.50 MiB. Both pipe modes produced zero. All four warmups reported 576 files,
239,173 types and 459,186 instantiations.

The serial pipe build had a higher sampled peak RSS in all eight 500-SFC
rounds. Its median wall time was 301 ms lower, with five wins. Overlapped
pipes were faster in four of eight rounds at that size and slower in seven
of eight at 100 SFCs. The spread and reversals across sizes make a general
end-to-end speedup hard to establish. At 500 SFCs the serial in-memory Vite
stage alone took 6.85 s of the 8.13 s median total.

In a separate two-component run, tracing file operations with
`strace -f -e trace=%file` on `node transport.mjs memory --check` and
`node transport.mjs stream --check` showed no accesses to the snapshot
paths. The corresponding `split` control accessed those paths. An unimported
SFC in the checker project produced TS18069 in both pipe modes, even when
a file snapshot for that path was present.
