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

## Direct payload borrows in fast mode

AST nodes and checker types now build their headers after the payload
has its final address. The header can borrow the payload directly. This
removes the atomic store during publication and the atomic load when
projecting a payload. The header's temporary `Option` adds no space.

This comparison uses the same setup and repetition counts with
`TSRS_FAST=1`, the benchmark suite default. All 160 invocations agreed
on output and exit status for each project and checker count. Builds
were running concurrently, so elapsed times need a quiet rerun.

The first number is the original compiler at `9cb24ea7c20d`. The second
is the safe compiler with direct borrows.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.03 → 70.88 (−0.21%) | 1872.6 → 2995.0 (+59.94%) | 1416.0 → 1556.9 (+9.95%) |
| xstate-main | 5.50 → 5.31 (−3.46%) | 222.5 → 316.2 (+42.09%) | 154.1 → 171.3 (+11.16%) |
| webpack | 9.31 → 9.30 (−0.05%) | 443.7 → 596.6 (+34.46%) | 215.2 → 261.9 (+21.68%) |
| mikro-orm | 37.08 → 35.93 (−3.09%) | 1444.5 → 2143.5 (+48.39%) | 742.9 → 872.6 (+17.46%) |
| drizzle-orm | 5.25 → 5.33 (+1.42%) | 470.9 → 712.0 (+51.19%) | 178.5 → 223.2 (+25.08%) |

Compared with the preceding safe build with compact lists, direct borrows
reduced instructions on all five projects. Peak RSS was nearly unchanged
in the median and rose most on drizzle-orm.

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| vscode | −3.40% | −0.06% | −0.39% |
| xstate-main | −3.23% | +0.28% | −2.32% |
| webpack | −4.15% | −0.64% | −7.04% |
| mikro-orm | −4.68% | +0.12% | −7.67% |
| drizzle-orm | −4.24% | +1.23% | −2.29% |

### Symbol owners

A shared symbol can borrow the block that owns both its header and
declaration data. Each instance keeps separate flags and an ID. Only
the owner needs storage for the parent or symbol tables. On native
64-bit builds an instance takes 24 bytes instead of 32. A symbol with
its own declaration data stays at 56 bytes. The longer recursive type
chain required a higher limit when checking thread-safety traits.

Both runs below compare the previous direct-borrow build to this
change alone. The first used the benchmark default `TSRS_FAST=1` with
two measured single-checker and four measured default-checker runs.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.77 → 70.44 (-1.85%) | 2996.1 → 2983.1 (-0.43%) | 1453.8 → 1453.5 (-0.02%) |
| xstate-main | 5.30 → 5.32 (+0.44%) | 315.7 → 312.8 (-0.91%) | 161.7 → 165.2 (+2.17%) |
| webpack | 9.23 → 9.03 (-2.13%) | 596.0 → 594.4 (-0.27%) | 298.7 → 327.7 (+9.73%) |
| mikro-orm | 36.26 → 35.52 (-2.06%) | 2142.0 → 2118.0 (-1.12%) | 1247.6 → 1268.7 (+1.68%) |
| drizzle-orm | 5.37 → 5.42 (+0.95%) | 730.8 → 720.1 (-1.45%) | 293.3 → 283.4 (-3.35%) |

With `TSRS_FAST` unset there were two measured single-checker runs and
six measured default-checker runs.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.85 → 71.12 (-2.37%) | 2771.8 → 2764.1 (-0.28%) | 2703.2 → 3048.4 (+12.77%) |
| xstate-main | 5.41 → 5.43 (+0.47%) | 293.3 → 291.4 (-0.67%) | 220.4 → 213.8 (-3.01%) |
| webpack | 9.41 → 9.21 (-2.13%) | 467.6 → 464.6 (-0.64%) | 406.8 → 405.5 (-0.32%) |
| mikro-orm | 54.06 → 52.78 (-2.37%) | 1935.6 → 1920.4 (-0.79%) | 2382.7 → 2231.8 (-6.33%) |
| drizzle-orm | 5.36 → 5.35 (-0.12%) | 512.2 → 508.9 (-0.65%) | 275.8 → 266.3 (-3.46%) |

All 360 invocations matched on output and exit status within each group.
Both modes used less peak memory on every project. The instruction count
rose on xstate-main in both runs. Wall times varied with concurrent
builds. The VS Code samples for the changed binary in the second run
ranged from 2.36 to 3.98 seconds.

An alternative used three alignment bits to encode common flag sets and
allocated a separate record for the other combinations. It reduced
median peak RSS by 1.87% and 1.69% in the two modes. The corresponding
median instruction changes were +0.04% and −0.15%. Keeping the flags
separate saved more instructions on the larger workloads.

### Type nodes and intersection identity checks

A type node now uses one word. When the checker needs outer type
parameters, the list descriptor also holds the resolved type. Cloning a
cache creates a separate descriptor. An intersection keeps pending
constituents only while a search is incomplete. A finished search
stores a slice of identity keys. The address bits in these keys serve
only for equality checks during the graph's lifetime.

These measurements isolate the two changes against the same direct-borrow
build as the symbol comparison above. They exclude the symbol change.
Both comparisons rotated four builds, and all outputs and exit statuses
agreed. The first used fast mode and four measured default-checker runs.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.20 → 71.04 (-0.22%) | 2994.5 → 2983.3 (-0.37%) | 1574.6 → 1576.7 (+0.13%) |
| xstate-main | 5.42 → 5.42 (-0.18%) | 315.3 → 313.2 (-0.65%) | 172.9 → 178.7 (+3.35%) |
| webpack | 9.29 → 9.30 (+0.09%) | 595.8 → 589.5 (-1.05%) | 289.6 → 250.4 (-13.53%) |
| mikro-orm | 36.22 → 36.26 (+0.11%) | 2117.7 → 2117.8 (+0.00%) | 1090.7 → 1019.3 (-6.54%) |
| drizzle-orm | 5.43 → 5.42 (-0.14%) | 723.7 → 689.9 (-4.68%) | 228.1 → 221.7 (-2.79%) |

The repeat used six measured default-checker runs with `TSRS_FAST` unset.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.85 → 72.45 (-0.55%) | 2771.8 → 2762.3 (-0.34%) | 2703.2 → 2819.7 (+4.31%) |
| xstate-main | 5.41 → 5.42 (+0.24%) | 293.3 → 292.8 (-0.18%) | 220.4 → 221.8 (+0.62%) |
| webpack | 9.41 → 9.38 (-0.32%) | 467.6 → 465.2 (-0.51%) | 406.8 → 414.9 (+1.98%) |
| mikro-orm | 54.06 → 54.10 (+0.07%) | 1935.6 → 1902.4 (-1.72%) | 2382.7 → 2161.9 (-9.27%) |
| drizzle-orm | 5.36 → 5.35 (-0.12%) | 512.2 → 510.1 (-0.42%) | 275.8 → 274.0 (-0.65%) |

The median peak RSS reduction was 0.65% in fast mode and 0.42% in the
repeat. Instruction counts changed by less than 0.6% on each project.
Median elapsed time moved in opposite directions across the two runs.

### Mapped symbols and signature links

Mapped and spread members reuse their symbol IDs. A checked call without a
type predicate or a never return type stores a flag beside its resolved
signature. A second handle is needed only for a real effect or decorator
signature. On 64-bit builds a signature entry shrinks from 16 to 8 bytes.

With `TSRS_FAST` unset, these results compare the type-node and recursion
cache build above with the same build plus the two link changes. The
symbol layout was held constant. All 160 invocations in this four-build
comparison agreed on output and exit status for each project and checker
count. Concurrent builds limit the precision of the elapsed times.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.59 → 72.74 (+0.21%) | 2762.9 → 2752.4 (-0.38%) | 2248.1 → 2222.8 (-1.13%) |
| xstate-main | 5.40 → 5.41 (+0.10%) | 293.2 → 292.5 (-0.21%) | 194.7 → 194.0 (-0.36%) |
| webpack | 9.37 → 9.37 (+0.02%) | 464.5 → 465.0 (+0.10%) | 299.0 → 300.3 (+0.42%) |
| mikro-orm | 54.10 → 54.07 (-0.05%) | 1901.8 → 1893.1 (-0.46%) | 2965.0 → 2927.9 (-1.25%) |
| drizzle-orm | 5.53 → 5.35 (-3.32%) | 508.8 → 509.8 (+0.19%) | 428.0 → 416.4 (-2.71%) |

The median differences were +0.02% for instructions, −0.21% for RSS and
−1.13% for elapsed time. Peak RSS fell in three projects and rose by less
than 0.2% in two. A separate fast-mode comparison against the earlier
direct-borrow build included the type-node and recursion changes.
The combined median RSS reduction was 0.55%, with lower RSS on all five
projects, and the median instruction difference was +0.02%.

### Callable members and deferred references

A callable with one signature and no other members borrows a single slot.
If the checker later adds a property, the new member record keeps that
slot. A type reference without a syntax node now stores its lazy state
directly. Deferred references keep their syntax node and state together.

This fast-mode comparison isolates those two changes against the
direct-borrow build. All 160 invocations in the four-build run matched on
output and exit status within each project and checker count. The builds
running concurrently affected timing, particularly during the VS Code
single-checker runs.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.15 → 72.48 (+0.46%) | 2991.0 → 2974.1 (-0.56%) | 1726.8 → 1671.9 (-3.18%) |
| xstate-main | 5.50 → 5.32 (-3.19%) | 315.4 → 313.5 (-0.60%) | 200.9 → 193.2 (-3.84%) |
| webpack | 9.32 → 9.32 (+0.01%) | 605.8 → 593.7 (-2.00%) | 258.3 → 253.5 (-1.89%) |
| mikro-orm | 36.30 → 36.37 (+0.20%) | 2132.5 → 2129.5 (-0.14%) | 1143.4 → 1170.9 (+2.40%) |
| drizzle-orm | 5.31 → 5.31 (-0.01%) | 707.1 → 708.3 (+0.18%) | 275.4 → 272.9 (-0.93%) |

Median RSS fell by 0.56% and elapsed time by 1.89%. RSS increased on
Drizzle and elapsed time increased on MikroORM. The median change in
instructions was +0.01%.

### Union and intersection tails

Unions and intersections keep a typed optional reference to uncommon
fields. Even before the first write, its tag identifies the right kind
of record. Including the common structured data and the borrowed list,
the payload now takes 32 bytes on 64-bit targets and 16 bytes on WASI32.

This fast-mode run compares the direct-borrow build with a build changing
only the two tails. No compiler builds were running during measurement.
All 160 runs in the four-build comparison agreed on output and exit
status for each project and checker count.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.62 → 70.44 (-0.26%) | 2995.6 → 2984.3 (-0.38%) | 1063.7 → 1045.5 (-1.72%) |
| xstate-main | 5.30 → 5.28 (-0.45%) | 315.9 → 314.1 (-0.59%) | 128.4 → 127.5 (-0.75%) |
| webpack | 9.17 → 9.14 (-0.32%) | 603.2 → 594.3 (-1.47%) | 164.8 → 161.8 (-1.80%) |
| mikro-orm | 35.84 → 35.54 (-0.84%) | 2143.8 → 2103.4 (-1.88%) | 707.8 → 713.0 (+0.72%) |
| drizzle-orm | 5.31 → 5.30 (-0.11%) | 713.2 → 726.6 (+1.88%) | 270.4 → 264.8 (-2.06%) |
