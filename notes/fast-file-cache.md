# Sharing TypeScript roots in fast builds

## Within one build

A non-watch CLI `--fast --build` can use the existing declaration/JSON cache for TypeScript implementation files
listed as roots in multiple configs. Count overlap once before scheduling, using the exact file names from the
configs. Only duplicates enter the cache. This leaves files unique to one project in its loader regions so
`BuildTask::free_built_program` can release them. An import can hit the cache too if the file is a root of two
projects. Two projects that only import the same file do not qualify.

The name selects candidates. The existing `SourceFileParseOptions` key distinguishes path, spelling, JSX and
forced-module detection. The per-key mutex serializes parsing. `FileRegions` owns the text and tree until the
build ends, and `fileregions::bind` enters its region for the binder's `bind_once`. Each program resolves imports,
merges globals and checks types independently. As for declaration files, the build assumes stable inputs during
the command. JS outputs can become inputs during a build, so JS is excluded. The tradeoff is a scan of all roots
even on an up-to-date build and retention of overlapping roots until exit, even when only one consumer builds.
Watch already tracks changes and reuses parsed files. API and reference-mode builds keep their existing behavior.

## Release comparison for one build

Use Compiler and Compiler-Unions from the [benchmark catalog](../bench/projects.json) at
typescript-benchmarking revision `41f652ab2df5077b1115f73eaeefc2fe9f674132`.
For each solution, copy `tsconfig.json` to `second.json` next to it, then run
`tsrs -b DIR/tsconfig.json DIR/second.json --force --noEmit --pretty false --fast`. This deliberately models
complete overlap. For the disjoint control use the original two solutions together. Compare the parent binary
and the candidate in alternating order for seven pairs after one warmup pair. Diagnostics matched byte for byte
in every pair. Medians from macOS `/usr/bin/time -l`, before → after. Instructions are billions with
`--singleThreaded`. Peak RSS and wall time use the default fast builder and checker counts. Wall time has
10 ms resolution.

| Inputs | Instructions (B) | Peak RSS (MiB) | Wall (ms) |
| --- | ---: | ---: | ---: |
| Compiler twice | 2.849 → 2.494 | 104.7 → 79.3 | 140 → 130 |
| Compiler-Unions twice | 4.941 → 4.621 | 109.6 → 89.0 | 200 → 200 |
| Disjoint | 3.890 → 3.890 | 103.1 → 101.6 | 200 → 200 |

With full overlap the second project avoids 12.5% and 6.5% of total build instructions respectively.
Concurrent projects also hold fewer trees at peak. Serial builds release the first program before starting
the next and saw little RSS change (64.4 → 64.7 and 68.2 → 67.6 MiB). These results establish savings
for overlapping configs only. A single config checked once cannot hit this cache.
