# Safe compiler storage

The [source audit](unsafe-audit.md) covers the move from 466 handwritten
unsafe sites and 29 manual thread-safety implementations to zero of each.
The [porting guide](../docs/PORTING.md#memory-model-the-important-part)
describes the borrowing and mutation rules. The [earlier experiments](safe-storage-migration.md)
include versions that still used a reserved address range.

## What changed

- `1c143057f` removed the raw address reservation. Handles borrow the
  actual objects. The graph owns typed values with destructors and each
  worker owns its allocation cursor. Only process-lifetime graphs can
  skip recording destructors for values that live until exit.
- `4d0b0d9f9` through `520a2ed30` put small payloads in the node header,
  shared source descriptors and kept the common source range inline.
  The native 64-bit node header is 32 bytes. Other changes include
  smaller type headers and links, and reusing an existing diagnostic
  when a checker reports an identical simple error.
- `17b81f99b` uses a downward-growing bump for private workers. Shared
  regions still serialize access to their slabs. A nonempty slice of
  zero-sized values can have an address outside the bump. It consumes
  no room and must leave the accounting cursor alone.
- A checker list cell borrows an existing singleton slot. Absent, empty
  and nonempty slices keep distinct semantics, including the address
  of empty subslices. Immutable type lists store their full borrow.
  Property and element accesses need extra storage for an optional
  chaining token only when the token is present.

## Five-project measurements

These runs used the public projects and overlays pinned in
[`bench/projects.json`](../bench/projects.json), on an Apple M3 Max
with 14 cores and 36 GB of memory. The release builds used the same
Rust toolchain, full debug information and no stripping. Each invocation
used `-p <config> --noEmit --incremental false --pretty false` with
`TSRS_FAST` unset. The benchmark suite's fast mode is a separate workload.

Each compiler ran once to warm up, followed by two runs with
`--checkers 1` for instructions and four with the default checker count
for RSS and elapsed time. Compiler order rotated between runs. The tables
give medians excluding warmups. The macOS `time -l` counters include
kernel work. Some release builds ran concurrently, so the elapsed
times are particularly sensitive to load. These are screening results.

### Original compiler and compact lists

The first number is `9cb24ea7c20d`. The second is the safe compiler with
compact lists. All 160 invocations in the four-build comparison matched
on output and exit status within each project and checker count.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.00 → 74.62 (+2.21%) | 1718.2 → 2776.9 (+61.62%) | 2189.4 → 2577.8 (+17.74%) |
| xstate-main | 5.59 → 5.71 (+2.06%) | 209.2 → 294.8 (+40.91%) | 204.1 → 229.7 (+12.52%) |
| webpack | 9.49 → 9.88 (+4.07%) | 344.1 → 468.2 (+36.04%) | 396.3 → 465.4 (+17.45%) |
| mikro-orm | 55.93 → 56.14 (+0.37%) | 1385.1 → 1937.3 (+39.87%) | 1977.3 → 2223.5 (+12.45%) |
| drizzle-orm | 5.31 → 5.55 (+4.51%) | 349.0 → 512.0 (+46.70%) | 244.8 → 281.2 (+14.87%) |

### Incremental changes between safe builds

The allocator comparison used 120 invocations with matching results.
It compares the private bump to `520a2ed30`. The allocator-only executable
predates the zero-sized slice accounting correction. The compact-list
executable includes that correction. The two sets were measured separately.

| Project | Bump instructions | Bump RSS | Bump elapsed | List instructions | List RSS | List elapsed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| vscode | -3.33% | +0.26% | +17.79% | +0.62% | -1.49% | +3.19% |
| xstate-main | -3.25% | +0.39% | +2.77% | +1.85% | -1.19% | +1.71% |
| webpack | -2.07% | +0.72% | +0.07% | +0.99% | -1.34% | -1.01% |
| mikro-orm | -1.51% | -0.16% | -0.71% | -0.36% | -2.13% | -3.16% |
| drizzle-orm | -3.14% | -0.10% | -1.30% | -0.18% | -1.82% | -1.18% |

The allocator lowered instruction counts on all five projects. The list
changes lowered peak RSS on all five and increased instruction counts on
three. The original compiler still had lower peak RSS on every project.
