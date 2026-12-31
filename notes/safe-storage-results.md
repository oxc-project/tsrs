# Safe compiler storage

The [source audit](unsafe-audit.md) covers the move from 466 handwritten
unsafe sites and 29 manual thread-safety implementations to zero of each.
The [porting guide](../docs/PORTING.md#memory-model-the-important-part)
describes the borrowing and mutation rules. The [earlier experiments](safe-storage-migration.md)
include versions that still used a reserved address range. The
[architecture review](safe-storage-architecture.md) separates the cost
of wider links, retaining files and changes to graph access.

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

## Full fast-mode catalog after shrinking the checker records

The checker keeps a separate cache for each type query, so an entry
only needs a type ID and its result. A flow reachability entry holds a
node address and one result bit in the same word. This is only an
identity key. Lookups never convert that integer into a reference.
Private workers read the bump's remaining capacity when accounting for a
chunk, avoiding a second cursor update on every allocation.

These measurements include the changes above through union and
intersection tails. The comparison used the same machine, release
settings, inputs and flags as the fast-mode runs above, with compilation
stopped. Each project ran once to warm up, then four times per build and
checker count. The order rotated so every build ran once in each position.
All 880 invocations of the four builds matched on output and exit status
within each project and checker count.

Relative to `9cb24ea7c20d`, the median project retired 2.72% fewer
instructions with one checker. With the default checker count,
median peak RSS increased by 35.29% and elapsed time increased by 7.82%.
Every project used more memory and took longer than the original.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.59 → 69.11 (-2.10%) | 1881.8 → 2928.1 (+55.60%) | 861.2 → 971.4 (+12.80%) |
| xstate-main | 5.38 → 5.20 (-3.30%) | 223.3 → 307.0 (+37.49%) | 117.0 → 125.6 (+7.36%) |
| webpack | 9.17 → 8.96 (-2.31%) | 441.0 → 584.0 (+32.42%) | 147.0 → 168.9 (+14.96%) |
| mui-docs | 33.30 → 32.08 (-3.67%) | 1417.2 → 1673.1 (+18.06%) | 1020.5 → 1078.3 (+5.66%) |
| Compiler | 1.50 → 1.45 (-3.31%) | 73.7 → 95.6 (+29.71%) | 61.4 → 63.0 (+2.65%) |
| Compiler-Unions | 2.53 → 2.34 (-7.43%) | 78.5 → 102.5 (+30.68%) | 89.6 → 92.9 (+3.71%) |
| cal-diy | 27.24 → 26.33 (-3.32%) | 1552.4 → 2072.2 (+33.49%) | 638.8 → 691.7 (+8.28%) |
| formbricks-web | 35.95 → 35.07 (-2.45%) | 1712.1 → 2309.5 (+34.89%) | 710.4 → 789.3 (+11.12%) |
| supabase-studio | 40.45 → 36.46 (-9.87%) | 1419.6 → 1926.3 (+35.69%) | 783.5 → 857.3 (+9.42%) |
| t3code-server | 30.23 → 29.50 (-2.44%) | 1422.0 → 2073.0 (+45.78%) | 645.9 → 743.6 (+15.13%) |
| mikro-orm | 36.86 → 34.79 (-5.61%) | 1449.5 → 2049.8 (+41.41%) | 590.4 → 646.0 (+9.43%) |
| next-packages-next | 15.20 → 14.62 (-3.81%) | 576.3 → 755.7 (+31.12%) | 228.4 → 254.2 (+11.29%) |
| next-root | 16.81 → 16.52 (-1.75%) | 438.5 → 613.3 (+39.86%) | 391.8 → 405.2 (+3.41%) |
| storybook | 8.62 → 8.54 (-0.94%) | 424.7 → 549.6 (+29.40%) | 167.8 → 180.1 (+7.29%) |
| nuxt | 8.82 → 8.55 (-3.02%) | 422.5 → 551.2 (+30.46%) | 268.2 → 272.7 (+1.70%) |
| playwright | 6.52 → 6.33 (-2.89%) | 395.1 → 537.8 (+36.11%) | 201.8 → 222.5 (+10.29%) |
| drizzle-orm | 5.32 → 5.19 (-2.55%) | 472.5 → 706.4 (+49.49%) | 214.2 → 257.5 (+20.23%) |
| typeorm | 6.83 → 6.71 (-1.84%) | 227.1 → 300.9 (+32.50%) | 170.4 → 180.6 (+6.00%) |
| date-fns | 4.21 → 4.16 (-1.18%) | 169.1 → 222.7 (+31.70%) | 122.4 → 129.8 (+5.98%) |
| opencode-core | 21.95 → 21.51 (-2.03%) | 1597.3 → 2306.9 (+44.42%) | 844.2 → 898.7 (+6.46%) |
| lobehub | 154.34 → 152.14 (-1.43%) | 5737.6 → 8082.1 (+40.86%) | 4387.0 → 4697.2 (+7.07%) |
| sentry | 72.93 → 69.67 (-4.47%) | 1914.6 → 2789.6 (+45.70%) | 1113.7 → 1208.2 (+8.48%) |

Against `b82fb6522`, the safe build with direct payload borrows, all
22 projects improved on instructions and peak RSS. Elapsed time improved
on 17. The median changes were −2.00%, −2.54% and −1.62%, respectively.

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| vscode | -1.99% | -2.14% | -1.44% |
| xstate-main | -1.73% | -2.65% | -0.52% |
| webpack | -2.28% | -3.81% | -0.31% |
| mui-docs | -3.14% | -3.80% | -2.33% |
| Compiler | -1.79% | -2.06% | -1.73% |
| Compiler-Unions | -2.25% | -2.10% | -1.27% |
| cal-diy | -2.19% | -3.74% | -4.42% |
| formbricks-web | -2.03% | -2.45% | -1.99% |
| supabase-studio | -1.47% | -3.25% | +0.63% |
| t3code-server | -2.62% | -4.37% | -4.20% |
| mikro-orm | -2.88% | -2.86% | -5.60% |
| next-packages-next | -2.00% | -5.03% | -1.67% |
| next-root | -1.49% | -2.23% | -1.31% |
| storybook | -1.84% | -2.63% | -1.57% |
| nuxt | -1.49% | -1.97% | +2.13% |
| playwright | -2.15% | -1.33% | -17.60% |
| drizzle-orm | -4.11% | -1.44% | +3.09% |
| typeorm | -1.32% | -2.33% | +1.03% |
| date-fns | -0.79% | -1.60% | +0.30% |
| opencode-core | -0.79% | -4.40% | -3.48% |
| lobehub | -1.34% | -3.42% | -4.65% |
| sentry | -2.39% | -2.37% | -3.59% |

### Direct node, type and symbol headers

The safe builds before and after this change use the same sizes for nodes,
types and symbols. A typed enum now holds each node's or type's payload or
the borrow of that payload. Rust matches the variant directly. Removing
the intermediate family and path machinery also removes the need to test
whether an independently supplied tag matches a projection path. The
remaining integration cases exercise mismatched casts, arena growth,
and the addresses of joined headers and borrowed payloads.

Both runs compare against `4b0e07c44` in fast mode. The first uses two
measured single-checker and four measured default-checker runs per build.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.26 → 69.11 (-0.22%) | 2929.8 → 2931.8 (+0.07%) | 983.2 → 983.2 (+0.00%) |
| xstate-main | 5.20 → 5.19 (-0.09%) | 307.0 → 306.7 (-0.07%) | 125.0 → 124.7 (-0.25%) |
| webpack | 8.96 → 8.95 (-0.05%) | 581.6 → 588.1 (+1.12%) | 154.2 → 157.4 (+2.09%) |
| mikro-orm | 34.96 → 34.77 (-0.54%) | 2033.7 → 2052.9 (+0.94%) | 643.5 → 633.7 (-1.52%) |
| drizzle-orm | 5.17 → 5.17 (-0.08%) | 695.6 → 682.5 (-1.88%) | 168.0 → 164.7 (-1.95%) |

The repeat uses four measured runs of each configuration per build.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.06 → 68.55 (-0.74%) | 2926.3 → 2927.6 (+0.04%) | 1014.3 → 1042.9 (+2.82%) |
| xstate-main | 5.38 → 5.19 (-3.45%) | 306.8 → 306.9 (+0.03%) | 123.5 → 124.4 (+0.79%) |
| webpack | 8.95 → 8.95 (-0.07%) | 578.3 → 581.3 (+0.51%) | 162.2 → 159.0 (-1.95%) |
| mikro-orm | 34.79 → 34.91 (+0.33%) | 2032.3 → 2038.9 (+0.33%) | 640.6 → 641.1 (+0.09%) |
| drizzle-orm | 5.18 → 5.17 (-0.11%) | 677.5 → 697.7 (+2.97%) | 160.4 → 166.2 (+3.66%) |

All exits, output hashes and diagnostic counts matched. Across the five
projects the median instruction change was −0.09% and −0.11%. The median
elapsed change moved from −0.25% to +0.79% and peak RSS from +0.07% to
+0.33%. The two runs disagreed on the direction of the larger RSS changes
on Drizzle and of elapsed time on webpack. VS Code had a slow repetition
for all four binaries in the second run (1.52–1.71 s, versus 0.96–1.11 s
in the other repetitions). This is a simplification of the safe storage
implementation. These data do not establish a wall-time or RSS improvement.

Three further runs compared the same two binaries with four measured
runs per checker count. The figures below are medians of the changes
for the same five projects. Each run verified all 200 invocations,
including two other experiments.

| Run | Single-checker instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| 3 | −0.10% | 0.00% | −1.66% |
| 4 | −0.09% | −0.06% | −1.15% |
| 5 | −0.04% | −0.30% | +1.33% |

### Value and mapped symbol links

Each checker now keeps the resolved type and a single typed link in the
value symbol table. A common instantiated symbol inherits its target
from the owner of its declarations. A nested instance with a different
target records that target explicitly. The mapped key and synthetic
origin move into this same table. Where the key equals the property
name, both can use the same borrowed type until a write changes either
field. The value record shrank from 24 to 16 bytes on 64-bit targets.
For the uncommon case with independent fields, the extra record grew
from 48 to 64 bytes.

The baseline is the safe compiler with the direct headers from `78060d37f`. The comparison uses
the same release settings as the catalog run above, with a warmup
and four measured repetitions per checker count in interleaved order.
All 200 invocations across the four builds matched on output and status.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.48 → 68.42 (-0.09%) | 2929.1 → 2887.2 (-1.43%) | 1435.8 → 1059.5 (-26.21%) |
| xstate-main | 5.29 → 5.38 (+1.53%) | 307.6 → 303.1 (-1.47%) | 127.6 → 125.3 (-1.85%) |
| webpack | 9.15 → 9.04 (-1.13%) | 584.6 → 564.1 (-3.51%) | 159.7 → 161.9 (+1.37%) |
| mikro-orm | 35.05 → 35.01 (-0.11%) | 2069.2 → 1999.1 (-3.39%) | 681.9 → 658.2 (-3.48%) |
| drizzle-orm | 5.28 → 5.17 (-2.08%) | 676.7 → 669.2 (-1.11%) | 165.1 → 166.3 (+0.74%) |

The repeat used another interleaving with two different comparison
builds. The 200 outputs and exits matched again.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.43 → 68.42 (-0.01%) | 2933.4 → 2880.3 (-1.81%) | 963.9 → 955.1 (-0.91%) |
| xstate-main | 5.20 → 5.19 (-0.16%) | 308.6 → 302.8 (-1.87%) | 127.1 → 125.9 (-0.94%) |
| webpack | 8.95 → 8.94 (-0.12%) | 579.1 → 570.4 (-1.49%) | 158.3 → 159.8 (+0.93%) |
| mikro-orm | 34.71 → 34.68 (-0.08%) | 2044.4 → 2009.5 (-1.70%) | 630.5 → 644.7 (+2.25%) |
| drizzle-orm | 5.17 → 5.17 (-0.01%) | 688.7 → 674.3 (-2.09%) | 168.4 → 164.4 (-2.35%) |

Across the five projects peak RSS fell in both runs, by a median 1.47%
and 1.81%. VS Code elapsed times varied even for repeated runs of the
same binary. In the first comparison its baseline ranged from 1.27 to
1.76 seconds. The second comparison put that project's elapsed change
at −0.91%, far from the first run's −26.21%.

The first XState comparison increased retired instructions by 1.53%.
A follow-up on XState alone measured twelve single-checker and eight
default-checker runs per build, plus two warmups per build. It matched
output and status on all 88 invocations. The instruction change was
smaller than in the first comparison. Elapsed time still increased in
this follow-up.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| xstate-main | 5.21 → 5.21 (+0.11%) | 305.7 → 302.5 (-1.04%) | 173.0 → 178.5 (+3.16%) |

### Symbol table entries

The [earlier fingerprint experiment](safe-storage-migration.md#keeping-the-index-hash-with-the-symbol)
fit the hash alongside a four-byte handle. A borrowed symbol handle
now occupies eight bytes on native 64-bit targets. Moving the fingerprint
out of the vector retains the previous capacity for filtering lookups.

On 64-bit targets the symbol header had an unused four-byte word next
to the check flags. Each symbol now stores its immutable name fingerprint
there. This also covers a name proxy, the private symbol used to store a
target under a different name. On 32-bit targets the fingerprint stays
in the entry. The vector element dropped from twelve to eight bytes on
64-bit targets and stayed at eight bytes on 32-bit targets. An equal
fingerprint still requires a text comparison.

This change was first measured on its own against the same direct-header
build. These are the other two binaries in the 200-invocation repeat
above. The reduction in single-checker instructions and default-checker
peak RSS held for each project. VS Code took longer.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.43 → 68.29 (-0.20%) | 2933.4 → 2898.4 (-1.19%) | 963.9 → 984.4 (+2.14%) |
| xstate-main | 5.20 → 5.19 (-0.19%) | 308.6 → 305.4 (-1.04%) | 127.1 → 126.9 (-0.16%) |
| webpack | 8.95 → 8.93 (-0.21%) | 579.1 → 571.6 (-1.29%) | 158.3 → 152.4 (-3.74%) |
| mikro-orm | 34.71 → 34.67 (-0.13%) | 2044.4 → 2024.8 (-0.96%) | 630.5 → 624.4 (-0.97%) |
| drizzle-orm | 5.17 → 5.16 (-0.18%) | 688.7 → 677.0 (-1.71%) | 168.4 → 162.2 (-3.70%) |

The follow-up with twelve single-checker and eight default-checker
measurements per build also showed a small reduction in instructions
and memory on XState. The two measurements differed substantially in
elapsed time.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| xstate-main | 5.21 → 5.20 (-0.11%) | 305.7 → 304.7 (-0.32%) | 173.0 → 155.2 (-10.30%) |

## Full fast-mode catalog after the symbol changes

This run compares `28f35537c` to both the original compiler at
`9cb24ea7c20d` and the safe build at `78060d37f` before the two symbol
changes. A fourth build tried a smaller type header and signature,
short mapper arrays and direct allocation of member slots. All four used the same
release profile and pinned public projects with the catalog overlays
and `TSRS_FAST=1`. There were no concurrent compiler builds.

Each project and checker count ran one warmup per binary and four
measured runs per binary. Each binary occupied each position in the
run order once. Exit status and output bytes agreed for each project
and checker count across all 880 invocations, including warmups.

The percentages are medians of 22 per-project changes. Parentheses count
projects with a reduction. Instructions use one checker. Peak RSS
and elapsed time use the default checker count.

| Comparison | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| Original → symbol changes | -3.05% (22/22) | +31.13% (0/22) | +9.65% (0/22) |
| Previous safe build → symbol changes | -0.23% (20/22) | -2.75% (22/22) | -0.33% (14/22) |
| Symbol changes → experimental checker | +0.37% (2/22) | -2.44% (22/22) | +0.54% (10/22) |

### Original compiler to the safe compiler at 28f35537c

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.33 → 68.21 (-4.37%) | 1877.9 → 2848.7 (+51.70%) | 885.7 → 989.9 (+11.77%) |
| xstate-main | 5.38 → 5.19 (-3.50%) | 224.0 → 301.0 (+34.40%) | 122.4 → 127.1 (+3.86%) |
| webpack | 9.17 → 8.92 (-2.69%) | 446.0 → 560.9 (+25.77%) | 145.4 → 160.5 (+10.37%) |
| mui-docs | 33.33 → 32.00 (-4.00%) | 1415.0 → 1612.6 (+13.97%) | 1107.6 → 1114.0 (+0.58%) |
| Compiler | 1.50 → 1.44 (-3.61%) | 73.6 → 94.8 (+28.72%) | 58.8 → 63.5 (+8.00%) |
| Compiler-Unions | 2.53 → 2.34 (-7.50%) | 78.5 → 101.7 (+29.50%) | 88.5 → 95.6 (+8.11%) |
| cal-diy | 27.26 → 26.20 (-3.88%) | 1538.1 → 2002.1 (+30.17%) | 643.6 → 703.8 (+9.36%) |
| formbricks-web | 35.99 → 34.95 (-2.90%) | 1711.1 → 2247.6 (+31.35%) | 761.2 → 853.7 (+12.15%) |
| supabase-studio | 39.88 → 36.10 (-9.49%) | 1426.4 → 1867.2 (+30.90%) | 797.0 → 876.2 (+9.94%) |
| t3code-server | 30.22 → 29.41 (-2.70%) | 1406.3 → 2028.1 (+44.21%) | 656.0 → 765.8 (+16.74%) |
| mikro-orm | 36.83 → 34.64 (-5.96%) | 1426.8 → 1991.7 (+39.59%) | 612.6 → 654.5 (+6.84%) |
| next-packages-next | 15.19 → 14.58 (-4.05%) | 577.3 → 739.9 (+28.15%) | 235.2 → 261.6 (+11.21%) |
| next-root | 16.81 → 16.46 (-2.09%) | 439.1 → 602.9 (+37.31%) | 385.8 → 461.0 (+19.48%) |
| storybook | 8.61 → 8.51 (-1.18%) | 425.7 → 531.2 (+24.76%) | 169.4 → 187.4 (+10.62%) |
| nuxt | 8.78 → 8.52 (-2.94%) | 429.5 → 541.1 (+25.99%) | 195.8 → 204.6 (+4.51%) |
| playwright | 6.52 → 6.32 (-3.13%) | 413.9 → 522.8 (+26.28%) | 129.4 → 140.2 (+8.33%) |
| drizzle-orm | 5.24 → 5.18 (-1.28%) | 466.8 → 674.6 (+44.51%) | 155.2 → 172.6 (+11.21%) |
| typeorm | 6.83 → 6.70 (-1.92%) | 226.8 → 298.0 (+31.41%) | 167.4 → 178.5 (+6.65%) |
| date-fns | 4.21 → 4.15 (-1.37%) | 169.3 → 220.6 (+30.27%) | 123.7 → 127.7 (+3.20%) |
| opencode-core | 21.78 → 21.14 (-2.97%) | 1604.3 → 2263.7 (+41.10%) | 874.9 → 1000.6 (+14.37%) |
| lobehub | 154.29 → 151.26 (-1.96%) | 5739.4 → 7812.6 (+36.12%) | 5664.7 → 6485.7 (+14.49%) |
| sentry | 73.88 → 70.48 (-4.61%) | 1911.3 → 2688.6 (+40.67%) | 1445.2 → 1489.7 (+3.07%) |

### Effect of the two symbol changes together

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.45 → 68.21 (-0.34%) | 2933.8 → 2848.7 (-2.90%) | 1001.2 → 989.9 (-1.12%) |
| xstate-main | 5.20 → 5.19 (-0.16%) | 306.9 → 301.0 (-1.92%) | 127.2 → 127.1 (-0.08%) |
| webpack | 8.95 → 8.92 (-0.27%) | 584.6 → 560.9 (-4.05%) | 170.4 → 160.5 (-5.79%) |
| mui-docs | 32.09 → 32.00 (-0.28%) | 1698.9 → 1612.6 (-5.08%) | 1113.1 → 1114.0 (+0.08%) |
| Compiler | 1.45 → 1.44 (-0.19%) | 96.0 → 94.8 (-1.31%) | 63.5 → 63.5 (-0.01%) |
| Compiler-Unions | 2.35 → 2.34 (-0.21%) | 103.2 → 101.7 (-1.39%) | 94.9 → 95.6 (+0.76%) |
| cal-diy | 26.29 → 26.20 (-0.32%) | 2085.5 → 2002.1 (-4.00%) | 719.1 → 703.8 (-2.13%) |
| formbricks-web | 35.53 → 34.95 (-1.64%) | 2300.6 → 2247.6 (-2.31%) | 869.2 → 853.7 (-1.78%) |
| supabase-studio | 36.19 → 36.10 (-0.26%) | 1934.0 → 1867.2 (-3.46%) | 855.5 → 876.2 (+2.42%) |
| t3code-server | 29.48 → 29.41 (-0.24%) | 2084.6 → 2028.1 (-2.71%) | 781.9 → 765.8 (-2.06%) |
| mikro-orm | 34.72 → 34.64 (-0.25%) | 2048.8 → 1991.7 (-2.79%) | 687.5 → 654.5 (-4.80%) |
| next-packages-next | 14.61 → 14.58 (-0.22%) | 765.9 → 739.9 (-3.40%) | 263.1 → 261.6 (-0.57%) |
| next-root | 16.50 → 16.46 (-0.26%) | 614.2 → 602.9 (-1.84%) | 531.4 → 461.0 (-13.24%) |
| storybook | 8.52 → 8.51 (-0.21%) | 555.8 → 531.2 (-4.44%) | 187.5 → 187.4 (-0.03%) |
| nuxt | 8.55 → 8.52 (-0.27%) | 545.1 → 541.1 (-0.74%) | 209.8 → 204.6 (-2.48%) |
| playwright | 6.33 → 6.32 (-0.23%) | 536.5 → 522.8 (-2.56%) | 140.0 → 140.2 (+0.14%) |
| drizzle-orm | 5.18 → 5.18 (-0.04%) | 696.2 → 674.6 (-3.10%) | 171.4 → 172.6 (+0.69%) |
| typeorm | 6.71 → 6.70 (-0.24%) | 300.6 → 298.0 (-0.88%) | 176.2 → 178.5 (+1.29%) |
| date-fns | 4.15 → 4.15 (-0.13%) | 222.6 → 220.6 (-0.92%) | 129.4 → 127.7 (-1.29%) |
| opencode-core | 21.17 → 21.14 (-0.17%) | 2305.8 → 2263.7 (-1.83%) | 990.4 → 1000.6 (+1.03%) |
| lobehub | 150.69 → 151.26 (+0.37%) | 8080.1 → 7812.6 (-3.31%) | 6300.5 → 6485.7 (+2.94%) |
| sentry | 70.15 → 70.48 (+0.47%) | 2783.0 → 2688.6 (-3.39%) | 1581.0 → 1489.7 (-5.78%) |

### Type headers, mappers and checker lists

A type now holds one slot for its symbol and alias. Both are optional.
Only the case with two links needs a separate pair. Object constructors
can install the symbol directly. The header takes 32 bytes on a 64-bit
host and 24 bytes on wasm32, down from 40 and 32 respectively.

A type parameter keeps the `this` bit with its target and stores the
default directly until it needs a distribution result. A signature keeps
small arities inline. The cached arity and the no-predicate flag share
a byte. Larger arities still use the full-width fields. On a 64-bit
host a type parameter payload went from 56 to 40 bytes and a signature
went from 64 to 56.

Array mappers borrow short arrays directly, preserving both original
slice addresses. Conditional mappers can still reuse their short target
arrays. Member layouts allocate empty slots and collect occupied links
in order in the checker graph. This avoids temporary vectors. Inference
contexts can borrow an existing singleton slot.

The starting build is `28f35537c`. This fast-mode comparison used the same
release settings and machine as the catalog run above, with one warmup,
three single-checker runs and six default-checker runs per build and
project. All 330 invocations of the six builds matched on output and exit
status within each project and checker count. Peak RSS dropped on each
project. Both instructions and time rose on XState and Drizzle. The
three instruction counts on XState ranged from 5.19 to 5.37 billion for
the starting build and from 5.21 to 5.39 billion for the candidate.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.44 → 68.31 (-0.20%) | 2850.7 → 2795.7 (-1.93%) | 996.1 → 988.2 (-0.79%) |
| xstate-main | 5.20 → 5.38 (+3.50%) | 301.6 → 294.6 (-2.31%) | 123.1 → 128.2 (+4.10%) |
| webpack | 8.93 → 8.92 (-0.13%) | 558.4 → 554.6 (-0.69%) | 229.3 → 228.8 (-0.24%) |
| mikro-orm | 34.96 → 34.83 (-0.38%) | 1975.2 → 1899.9 (-3.81%) | 730.4 → 725.2 (-0.71%) |
| drizzle-orm | 5.16 → 5.17 (+0.28%) | 652.7 → 644.0 (-1.34%) | 170.3 → 171.2 (+0.57%) |

### Normal mode after shrinking the type headers

With `TSRS_FAST` unset, I ran the same five projects, release settings
and interleaving as above. Each build had one warmup and three measured
runs with one checker, then one warmup and six measured runs with the
default checker count. The end of a fixture run overlapped the first
warmup. All 330 outputs and statuses matched within each project and
checker count.

From `9cb24ea7c20d` to `f79acb0d5`, the median project retired 3.08%
fewer instructions but needed 32.25% more peak RSS and 8.44% more time.
With the default checker count on VS Code, cycles per instruction
increased 11.0% and page reclaims increased 29.7%. These counters
include kernel activity. They do not isolate a single cause for the
extra time.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.86 → 69.64 (-3.08%) | 1710.9 → 2607.8 (+52.43%) | 1964.2 → 2196.6 (+11.83%) |
| xstate-main | 5.56 → 5.31 (-4.34%) | 209.2 → 276.9 (+32.34%) | 179.2 → 189.7 (+5.86%) |
| webpack | 9.38 → 9.11 (-2.85%) | 344.7 → 437.3 (+26.88%) | 266.7 → 289.3 (+8.44%) |
| mikro-orm | 55.46 → 52.95 (-4.53%) | 1387.6 → 1702.5 (+22.69%) | 1924.7 → 2064.2 (+7.25%) |
| drizzle-orm | 5.30 → 5.20 (-1.92%) | 348.7 → 461.2 (+32.25%) | 231.1 → 255.4 (+10.50%) |

The change from `28f35537c` to `f79acb0d5` reduced peak RSS across
the five projects in both modes. In normal mode it also increased
instructions on four projects and elapsed time on three.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.55 → 69.64 (-1.29%) | 2652.0 → 2607.8 (-1.67%) | 2142.6 → 2196.6 (+2.52%) |
| xstate-main | 5.30 → 5.31 (+0.29%) | 281.3 → 276.9 (-1.57%) | 189.9 → 189.7 (-0.08%) |
| webpack | 9.10 → 9.11 (+0.07%) | 445.6 → 437.3 (-1.86%) | 289.8 → 289.3 (-0.19%) |
| mikro-orm | 52.17 → 52.95 (+1.49%) | 1778.6 → 1702.5 (-4.28%) | 2042.5 → 2064.2 (+1.06%) |
| drizzle-orm | 5.19 → 5.20 (+0.26%) | 478.9 → 461.2 (-3.69%) | 251.5 → 255.4 (+1.53%) |

### Sharing the upper word of type cache keys

Unaliased pairs in the union and intersection caches share a high word.
These entries keep only the low word alongside the type. Instantiations
of a generic object use the same layout as long as the high word stays
constant. The first different high word restores full keys throughout that
object's cache. The comparison still covers all 128 bits, including after
a fork. On a 64-bit host each compact entry takes 16 bytes, down from 24.

Two interleaved comparisons used the same release configuration and
machine as the catalog above with `TSRS_FAST=1`. The control has the
type headers in `f79acb0d5`. Each comparison included one warmup per
mode, three single-checker runs and six default-checker runs per build
and project. All 220 invocations in the first comparison and all 330
in the second matched on output and status within each project and
checker count. The first VS Code warmup overlapped the end of a lint
run. In the second comparison some single-checker VS Code runs
overlapped regression fixtures.

The median reduction in peak RSS was 0.64% and 0.60%. MikroORM and
Drizzle used less memory in both runs. VS Code took longer both times.
The median wall time across projects rose 0.27% in the first comparison
and fell 0.77% in the second. The instruction changes were inconsistent.

First comparison

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.27 → 69.28 (+0.01%) | 2799.6 → 2794.3 (-0.19%) | 1322.4 → 1545.3 (+16.86%) |
| xstate-main | 5.21 → 5.21 (+0.02%) | 294.8 → 292.9 (-0.64%) | 161.6 → 162.0 (+0.27%) |
| webpack | 8.92 → 8.92 (-0.02%) | 550.3 → 551.7 (+0.25%) | 175.8 → 180.1 (+2.40%) |
| mikro-orm | 34.82 → 34.84 (+0.06%) | 1906.5 → 1870.7 (-1.88%) | 721.6 → 714.4 (-0.99%) |
| drizzle-orm | 5.19 → 5.19 (-0.02%) | 639.1 → 632.0 (-1.12%) | 189.9 → 181.8 (-4.29%) |

Second comparison

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.29 → 68.39 (-1.30%) | 2797.2 → 2796.6 (-0.02%) | 1041.0 → 1055.7 (+1.41%) |
| xstate-main | 5.39 → 5.39 (+0.02%) | 295.4 → 293.6 (-0.60%) | 127.6 → 126.5 (-0.81%) |
| webpack | 9.10 → 8.93 (-1.86%) | 552.0 → 550.4 (-0.27%) | 165.8 → 164.5 (-0.77%) |
| mikro-orm | 34.80 → 34.81 (+0.03%) | 1907.3 → 1865.6 (-2.19%) | 686.1 → 681.2 (-0.70%) |
| drizzle-orm | 5.18 → 5.18 (+0.00%) | 653.8 → 634.6 (-2.94%) | 171.7 → 168.4 (-1.93%) |

### Two-word mappers and compact checker links

A type mapper takes two words on both pointer widths. Its first word
identifies the kind and the first operand. The second carries the other
operand and the escape marker. A checker keeps the upper bits of a group
of aligned addresses once and stores outliers in full. An ID group needs
an explicit lookup table only when entries arrive out of order. Checking
an identifier also reuses its syntax parent and declaration information
across reads that cannot change them.

This comparison includes the cache change at `50b389c60`. The previous
safe control has the runtime code of `f79acb0d5`. The other two builds
were the original compiler at `9cb24ea7c20d` and a separate experiment
changing how a symbol finds its declaration owner. That experiment raised
median instructions 0.45% and RSS 0.22% over the safe control, with a
0.04% drop in elapsed time. It stayed out of this change.

The release builds used Rust 1.100.1, full debug information, fat LTO,
one codegen unit and no stripping. Cargo's profile fingerprint differed
across the workspace lint change. The release profiles in the Cargo unit
graphs matched, as did the compiler, features, target and Rust flags.
For each project and build there was a warmup in each mode, four measured
single-checker runs and eight at the default checker count. The four
builds rotated through all positions with `TSRS_FAST=1`. No builds or
fixture runs overlapped this comparison. All 280 invocations agreed on
output and exit status within each project and checker count.

Against the previous safe control the median changes were +0.25% in
single-checker instructions, -1.84% in default peak RSS and -1.69% in
default elapsed time. RSS fell on all five projects. Instructions rose
on all five, and VS Code also took longer.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.30 → 69.53 (+0.33%) | 2799.0 → 2758.7 (-1.44%) | 2091.5 → 2121.6 (+1.44%) |
| xstate-main | 5.21 → 5.22 (+0.25%) | 294.4 → 292.0 (-0.82%) | 198.0 → 196.8 (-0.59%) |
| webpack | 8.92 → 9.04 (+1.28%) | 550.1 → 539.9 (-1.84%) | 424.5 → 370.9 (-12.64%) |
| mikro-orm | 34.84 → 34.86 (+0.05%) | 1905.3 → 1830.6 (-3.92%) | 1292.3 → 1250.8 (-3.21%) |
| drizzle-orm | 5.18 → 5.19 (+0.14%) | 643.1 → 623.5 (-3.05%) | 269.1 → 264.6 (-1.69%) |

Against the original compiler, median instructions fell 1.48%. Peak RSS
rose 30.91% and elapsed time rose 4.54%. Wall times varied substantially
between comparisons, particularly on webpack.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.47 → 69.53 (-1.33%) | 1861.1 → 2758.7 (+48.23%) | 1886.2 → 2121.6 (+12.48%) |
| xstate-main | 5.38 → 5.22 (-2.92%) | 223.1 → 292.0 (+30.91%) | 193.0 → 196.8 (+2.01%) |
| webpack | 9.17 → 9.04 (-1.48%) | 441.8 → 539.9 (+22.22%) | 283.2 → 370.9 (+30.96%) |
| mikro-orm | 36.87 → 34.86 (-5.47%) | 1430.9 → 1830.6 (+27.93%) | 1233.2 → 1250.8 (+1.42%) |
| drizzle-orm | 5.24 → 5.19 (-1.07%) | 469.3 → 623.5 (+32.85%) | 253.1 → 264.6 (+4.54%) |

### Normal mode with compact mappers and links

All 330 runs used the five projects and release settings above with
`TSRS_FAST` unset. Output and exit status matched for each project and
checker count. Six builds rotated through one warmup per mode, three
measured runs with one checker and six with the default checker count.
No compiler builds or test suites ran during this comparison. The machine
was busy. Compare times within this run only.

From `9cb24ea7c20d` to `72953cbf8` the median project retired 2.72%
fewer instructions. Its peak RSS rose 29.47% and elapsed time rose
10.95%. Only MikroORM was faster in this run.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.05 → 70.92 (-1.57%) | 1707.6 → 2563.9 (+50.15%) | 3517.8 → 3920.9 (+11.46%) |
| xstate-main | 5.59 → 5.33 (-4.58%) | 209.4 → 273.7 (+30.72%) | 305.8 → 339.3 (+10.95%) |
| webpack | 9.40 → 9.14 (-2.72%) | 344.3 → 431.0 (+25.20%) | 459.2 → 510.5 (+11.18%) |
| mikro-orm | 55.83 → 53.01 (-5.05%) | 1388.4 → 1638.3 (+18.00%) | 2660.2 → 2590.6 (-2.62%) |
| drizzle-orm | 5.30 → 5.21 (-1.66%) | 349.2 → 452.2 (+29.47%) | 307.2 → 328.0 (+6.75%) |

From the previous safe control (`f79acb0d5`) to `72953cbf8`, median
instructions rose 0.18%, peak RSS fell 1.70% and elapsed time fell 0.98%.
XState took longer. This includes the change to cache keys.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.80 → 70.92 (+0.18%) | 2608.2 → 2563.9 (-1.70%) | 3921.6 → 3920.9 (-0.02%) |
| xstate-main | 5.31 → 5.33 (+0.30%) | 276.4 → 273.7 (-0.98%) | 335.5 → 339.3 (+1.15%) |
| webpack | 9.13 → 9.14 (+0.15%) | 437.4 → 431.0 (-1.47%) | 516.6 → 510.5 (-1.17%) |
| mikro-orm | 53.20 → 53.01 (-0.35%) | 1701.6 → 1638.3 (-3.72%) | 2793.6 → 2590.6 (-7.27%) |
| drizzle-orm | 5.20 → 5.21 (+0.21%) | 461.3 → 452.2 (-1.97%) | 331.2 → 328.0 (-0.98%) |

Two experiments left the control's memory use essentially unchanged.
Changing symbol owner lookup increased instructions on all five projects
(median +0.42%) and so did a two-byte identifier lookup table (+0.10%).
Neither change is in the compiler.

### Releasing a diagnostic worker's storage

The remaining build gave each eligible one-shot `--noEmit` worker private
storage in Go-compatible history mode. Each checker kept its entire
queue, including its earlier type decisions. Once that queue had returned
its diagnostics, the worker could release the storage for its types and
links. Source files, symbols, file diagnostics and the assignment of files
to checkers were unchanged.

Against the same `f79acb0d5` control, this experiment reduced default
peak RSS on VS Code, XState and webpack. The change on MikroORM and
Drizzle was within 0.02%. The median instruction count went up 0.15%.
There is no other checker to overlap with when only one is running.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.80 → 70.91 (+0.15%) | 2608.2 → 2547.4 (-2.33%) | 3921.6 → 3885.3 (-0.92%) |
| xstate-main | 5.31 → 5.33 (+0.32%) | 276.4 → 262.0 (-5.23%) | 335.5 → 324.0 (-3.41%) |
| webpack | 9.13 → 9.17 (+0.43%) | 437.4 → 399.2 (-8.73%) | 516.6 → 503.9 (-2.45%) |
| mikro-orm | 53.20 → 53.28 (+0.15%) | 1701.6 → 1701.8 (+0.01%) | 2793.6 → 2721.9 (-2.57%) |
| drizzle-orm | 5.20 → 5.20 (-0.02%) | 461.3 → 461.2 (-0.02%) | 331.2 → 330.2 (-0.32%) |

A second run compared the same code restricted to parallel checks
with its direct parent, `72953cbf8`. The CLI gives private storage to
a one-shot worker only when it could run with at least one other
worker. Explicitly single-threaded checks keep their existing storage.
Four builds rotated through one warmup per mode, four single-checker
runs and eight default-checker runs. All 280 invocations agreed on
output, diagnostics and exit status within each project and mode.

On VS Code, XState and webpack, all eight paired peak measurements
improved. MikroORM and Drizzle changed by less than 0.03%. The median
project used 1.94% less peak memory, retired 0.02% more instructions
and took 1.12% longer. The timing differences changed sign across
repetitions on each project. There was no consistent speedup.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.86 → 69.86 (+0.00%) | 2564.1 → 2514.5 (-1.94%) | 2866.1 → 2899.1 (+1.15%) |
| xstate-main | 5.32 → 5.32 (+0.09%) | 273.7 → 257.0 (-6.07%) | 254.0 → 249.4 (-1.79%) |
| webpack | 9.13 → 9.23 (+1.12%) | 431.6 → 392.4 (-9.09%) | 392.4 → 391.6 (-0.21%) |
| mikro-orm | 52.72 → 52.70 (-0.04%) | 1638.8 → 1639.1 (+0.02%) | 2564.7 → 2622.3 (+2.24%) |
| drizzle-orm | 5.22 → 5.22 (+0.02%) | 452.7 → 452.8 (+0.02%) | 327.9 → 331.6 (+1.12%) |

### Conditional result allocation

The other comparison in the four-build run deferred allocation of the
five cached branch and constraint results on a conditional type. The
control was `f79acb0d5`. This experiment reduced median peak RSS by
0.21% and elapsed time by 0.24%. Instructions increased on all five
projects, with a median change of +0.25%. Peak RSS was lower in all
eight pairs for MikroORM and Drizzle. This change is separate from
the diagnostic worker change.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.22 → 70.69 (+0.67%) | 2607.7 → 2605.2 (-0.09%) | 2838.4 → 2850.6 (+0.43%) |
| xstate-main | 5.31 → 5.32 (+0.17%) | 276.7 → 276.1 (-0.21%) | 257.2 → 254.6 (-1.01%) |
| webpack | 9.12 → 9.21 (+1.03%) | 437.3 → 437.1 (-0.04%) | 384.9 → 394.8 (+2.57%) |
| mikro-orm | 52.89 → 53.02 (+0.25%) | 1701.7 → 1691.7 (-0.59%) | 2671.6 → 2639.9 (-1.19%) |
| drizzle-orm | 5.21 → 5.22 (+0.08%) | 461.6 → 457.0 (-1.00%) | 330.1 → 329.3 (-0.24%) |

### Short syntax lists, checker records and direct substitutions

On 64-bit hosts a node list now occupies 16 bytes, down from 24. Lists
of up to five nodes borrow their original slots. A longer list has a
separate descriptor. Missing lists, empty subslices and deferred lists
remain distinguishable. Signatures use 48 bytes instead of 56. An
instantiation can read its declaration from its immediate target. A
nested instantiation keeps a copy so the lookup takes at most one hop.
A type reference uses 32 bytes instead of 40. String literal types
borrow their spelling directly, and conditional types allocate their
five cache slots on the first write.

The scanner classifies pairs of ASCII bytes in full blocks. The checker
can reuse a symbol's name hash, copy a declaration list descriptor when
it creates a property, and skip initializing absent aliases. It reads
mapper targets only after a source matches. A merge of two direct
substitutions can take the same path as a single substitution.

I measured two groups separately against `72953cbf8` in fast mode. The
first includes the changes to signatures, type references, literal types
and conditional types. The second includes the shorter node lists,
scanner, symbol and mapper changes and alias initialization. Each build
ran once to warm up, then three times with a single checker for
instructions and six times with the default count for RSS and elapsed
time. All 330 invocations across six builds agreed on exit status,
output and diagnostics within each project and mode.

The first group reduced median peak RSS on four projects. Across the
five projects the median change was −0.81% in RSS, +0.18% in instructions
and less than 0.01% in elapsed time.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.70 → 68.79 (+0.13%) | 2760.0 → 2737.5 (-0.81%) | 1645.6 → 1606.1 (-2.40%) |
| xstate-main | 5.23 → 5.22 (-0.09%) | 291.7 → 290.2 (-0.50%) | 172.3 → 172.3 (-0.00%) |
| webpack | 8.94 → 8.96 (+0.18%) | 543.1 → 536.3 (-1.26%) | 222.2 → 223.2 (+0.47%) |
| mikro-orm | 34.92 → 35.14 (+0.65%) | 1834.0 → 1810.3 (-1.29%) | 960.5 → 962.3 (+0.18%) |
| drizzle-orm | 5.19 → 5.39 (+3.80%) | 609.1 → 628.3 (+3.16%) | 220.8 → 217.4 (-1.56%) |

The second group also reduced peak RSS on four projects. The median
changes were −0.62% in RSS, +0.33% in instructions and −2.66% in elapsed
time. Drizzle used more memory with both groups. Repetitions on this
project vary by tens of MiB even for the same executable.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.70 → 69.64 (+1.37%) | 2760.0 → 2734.3 (-0.93%) | 1645.6 → 1601.9 (-2.66%) |
| xstate-main | 5.23 → 5.24 (+0.29%) | 291.7 → 289.9 (-0.62%) | 172.3 → 168.6 (-2.18%) |
| webpack | 8.94 → 8.97 (+0.33%) | 543.1 → 538.0 (-0.94%) | 222.2 → 215.6 (-2.96%) |
| mikro-orm | 34.92 → 35.27 (+1.01%) | 1834.0 → 1826.7 (-0.40%) | 960.5 → 946.8 (-1.43%) |
| drizzle-orm | 5.19 → 5.20 (+0.16%) | 609.1 → 626.9 (+2.93%) | 220.8 → 212.0 (-3.98%) |

Two separate experiments traded too much CPU work for smaller records.
A 24-byte type header encoded common object flag combinations in a table.
Median peak RSS fell 0.87%, instructions rose 9.62% and elapsed time rose
4.65%. An eight-way tagged link for 16-byte symbol instances lowered RSS
by 0.74% and elapsed time by 0.16%, with 2.47% more instructions. Both
experiments raised instruction counts on all five projects.

In another 330-run fast-mode comparison, the build with both groups
also included the diagnostic worker change from `0bf02d292`. The control
was again `72953cbf8`. All outputs, diagnostic counts and exit codes
matched by project and checker count. Peak RSS fell on four projects
and in all six pairs on VS Code and XState. The median changes were
−1.13% for peak RSS, +0.73% for instructions and +1.77% for elapsed
time. The timing result from the second group did not repeat in this
combination.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 68.54 → 68.82 (+0.40%) | 2761.1 → 2714.2 (-1.70%) | 1580.9 → 1635.2 (+3.44%) |
| xstate-main | 5.21 → 5.26 (+0.97%) | 291.7 → 288.6 (-1.04%) | 162.1 → 162.7 (+0.37%) |
| webpack | 8.95 → 8.99 (+0.45%) | 544.0 → 533.1 (-2.00%) | 216.9 → 220.7 (+1.77%) |
| mikro-orm | 34.83 → 35.22 (+1.10%) | 1829.0 → 1808.3 (-1.13%) | 1034.4 → 1071.2 (+3.56%) |
| drizzle-orm | 5.35 → 5.39 (+0.73%) | 630.5 → 632.2 (+0.26%) | 461.7 → 411.9 (-10.80%) |

I also tried giving source-backed string and numeric literals extra
variants in the node enum. This forced the compiler to translate
between storage variants and syntax data tags on unrelated nodes.
That version alone used 0.20% less peak memory, retired 2.16% more
instructions and took 2.58% longer at the median. The binary had ten
out-of-line copies of `NodeLinks::variant`, compared with zero in
the control. I left those extra variants out.

### Source literals, optional syntax and sparse member lookup

Short string and numeric literals can use the end of their source range
and a length in the header when the original spelling matches. Access to
the mutable payload, or moving the end of the range, publishes a complete
record first. Concurrent readers use the same winning record. Frozen
seeds start with the record so each checker can overlay its own writes.

A plain type reference fits in the header. Declarations with optional
syntax keep it beside the binding when needed. Short checker lists borrow
arrays of the appropriate length. Member lookup can cache the first three
entries of a larger layout before allocating all its slots. Full
enumeration still fills the slots in their original order. In fast mode
a CLI invocation expecting parallel checks parses bundled libraries up
front, since parallel checkers normally force those lists anyway.

I compared six builds in normal mode on the same machine, with the
release settings above, one warmup per mode, four interleaved repetitions
for single-checker instructions and six with the default checker count
for RSS and wall time. All 360 runs agreed on output and exit status.
Giving source literals their own node variants cost 3.00% more
instructions than `5b35a8c3d` on the median project. Using the same
variant for both forms instead saved 2.20% relative to that experiment
and reduced instructions on all five projects.

The table compares the complete change with `5b35a8c3d`. Peak RSS fell
in 29 of the 30 pairs. The median changes were −3.07% peak RSS, +1.29%
instructions and +0.46% elapsed time. The CPU cost was largest on VS Code.
The source includes a Clippy simplification of a token flag getter and
formatting and comment changes made after starting the release build.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.09 → 72.04 (+2.79%) | 2471.6 → 2395.7 (-3.07%) | 2878.7 → 2920.5 (+1.45%) |
| xstate-main | 5.37 → 5.44 (+1.23%) | 257.0 → 252.8 (-1.64%) | 256.8 → 258.5 (+0.66%) |
| webpack | 9.18 → 9.33 (+1.67%) | 387.5 → 375.8 (-3.02%) | 390.7 → 392.5 (+0.46%) |
| mikro-orm | 53.23 → 53.91 (+1.29%) | 1619.1 → 1560.7 (-3.60%) | 2152.5 → 2102.5 (-2.32%) |
| drizzle-orm | 5.44 → 5.40 (-0.72%) | 445.6 → 427.5 (-4.08%) | 282.6 → 281.3 (-0.46%) |

Against the original compiler at `9cb24ea7c20d` in that same run,
the median changes were −0.59% instructions, +21.03% peak RSS and
+7.43% wall time. VS Code's single-checker peak was also substantially
higher, so checker concurrency alone cannot account for the difference.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.00 → 72.04 (+0.07%) | 1711.8 → 2395.7 (+39.95%) | 2648.1 → 2920.5 (+10.29%) |
| xstate-main | 5.57 → 5.44 (-2.35%) | 208.9 → 252.8 (+21.03%) | 240.6 → 258.5 (+7.43%) |
| webpack | 9.39 → 9.33 (-0.59%) | 345.0 → 375.8 (+8.92%) | 363.4 → 392.5 (+8.00%) |
| mikro-orm | 55.52 → 53.91 (-2.90%) | 1384.0 → 1560.7 (+12.77%) | 1995.5 → 2102.5 (+5.36%) |
| drizzle-orm | 5.41 → 5.40 (-0.17%) | 349.2 → 427.5 (+22.42%) | 262.8 → 281.3 (+7.03%) |

### Sharing a literal value between its fresh and regular types

The two types still get separate IDs, symbol and alias fields, flags
and object flags. Both headers borrow one literal record. This saves
32 bytes on a 64-bit build each time the checker makes a fresh type.
The cached fresh header stays local to each checker overlay when the
regular type belongs to a frozen seed.

I compared this change with `7f9c81b15` in two four-build fast-mode
runs. Each used one warmup per project and mode, three interleaved
single-checker repetitions for instructions and four default-checker
repetitions for memory and elapsed time. All 360 invocations agreed
on output and status within each project and mode.

The table pools the measured runs for each binary. The median project
used 0.42% less peak RSS and retired 0.16% more instructions. Peak RSS
fell in 27 of 40 pairs, including all eight on VS Code. The median of
the paired RSS changes on webpack was +0.95%. Elapsed time was noisy.
The median change using the table was +1.16%, while taking paired
changes before the median gave −0.38%. I would not infer a speedup.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.62 → 70.14 (+0.76%) | 2634.1 → 2623.2 (-0.42%) | 1087.3 → 1099.9 (+1.16%) |
| xstate-main | 5.31 → 5.32 (+0.16%) | 280.1 → 279.1 (-0.37%) | 127.5 → 127.1 (-0.31%) |
| webpack | 9.14 → 9.12 (-0.21%) | 521.5 → 521.1 (-0.08%) | 164.2 → 167.2 (+1.82%) |
| mikro-orm | 35.75 → 35.89 (+0.40%) | 1768.0 → 1751.9 (-0.91%) | 663.2 → 680.7 (+2.63%) |
| drizzle-orm | 5.27 → 5.26 (-0.04%) | 588.4 → 583.3 (-0.87%) | 173.8 → 170.0 (-2.23%) |

The second run included an experiment combining smaller declaration
and list records, compact symbol instances and reuse of a slot during
symbol resolution. Adding those changes to the shared literal build
reduced median RSS by 0.94%, increased instructions by 1.81% and took
1.69% longer. Also caching name descriptors and using smaller directories
for sparse groups brought the combined change against `7f9c81b15` to
−2.40% peak RSS, +2.12% instructions and +4.19% elapsed time. Both
combinations were slower on all five projects than `7f9c81b15`.
I left them out of this change.

### Reusing slots after enumerating members

When enumeration fills every slot, each index also identifies the same
symbol in the resulting property list. Subsequent reads can use that list
and a subsequent write can build a fresh writable array. Only the frame that
installed the writable array can return it to this checker's pool. Partial
lists, replacement layouts and the shared graph keep their storage.

The comparison state for an inference context fits beside its flags.
A four-argument conditional mapper keeps its last target in the mapper
itself. Both records save eight bytes on 64-bit hosts. The same build
reads short identifier lengths from their tags and avoids checking the
local symbol cache twice on a miss.

I compared this build against `8339a3968` in fast mode using the same
release settings, counters and pinned projects as above. Two interleaved
runs had one warmup per project and mode, three single-checker measurements
and respectively four and six default-checker measurements per build.
Compiler output and exit status matched within each project and checker
count in all 180 and 330 invocations.

The first comparison had a median change of +0.13% in instructions,
−0.82% in peak RSS and less than 0.01% in wall time. MikroORM took
6.24% longer in that run. The repeat below measured −0.22% instructions,
−0.34% peak RSS and +0.10% wall time. Median RSS was lower on all five
projects in both comparisons. The VS Code and Webpack memory differences
in the repeat are small enough to be noise. Webpack took longer in both
runs.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.57 → 69.41 (-0.23%) | 2623.7 → 2623.4 (-0.01%) | 951.4 → 984.4 (+3.48%) |
| xstate-main | 5.31 → 5.32 (+0.10%) | 278.7 → 277.8 (-0.34%) | 126.8 → 125.7 (-0.88%) |
| webpack | 9.12 → 9.10 (-0.22%) | 515.5 → 515.1 (-0.08%) | 153.3 → 156.2 (+1.93%) |
| mikro-orm | 35.88 → 35.60 (-0.77%) | 1751.8 → 1731.1 (-1.18%) | 619.8 → 620.4 (+0.10%) |
| drizzle-orm | 5.26 → 5.27 (+0.06%) | 599.2 → 581.7 (-2.92%) | 164.1 → 162.1 (-1.26%) |

Against the original compiler at `9cb24ea7c20d` in the repeat, median
instructions were 1.09% lower. Peak RSS was still 23.97% higher and
elapsed time was 12.43% higher.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.25 → 69.41 (-1.19%) | 1889.5 → 2623.4 (+38.84%) | 856.9 → 984.4 (+14.88%) |
| xstate-main | 5.37 → 5.32 (-1.09%) | 224.1 → 277.8 (+23.97%) | 118.9 → 125.7 (+5.68%) |
| webpack | 9.15 → 9.10 (-0.55%) | 440.7 → 515.1 (+16.89%) | 137.4 → 156.2 (+13.71%) |
| mikro-orm | 36.82 → 35.60 (-3.29%) | 1448.8 → 1731.1 (+19.49%) | 559.0 → 620.4 (+10.99%) |
| drizzle-orm | 5.24 → 5.27 (+0.56%) | 468.9 → 581.7 (+24.06%) | 144.2 → 162.1 (+12.43%) |

A separate four-build comparison used the same configuration and four
default-checker measurements. Moving IDs out of a 24-byte node header
and encoding common flag combinations reduced peak RSS by 1.68% but
increased instructions by 3.64% compared with `8339a3968`. Keeping
IDs in the payloads of calls and element and property accesses changed
those numbers to −2.26% and +3.66%. All 180 outputs and statuses agreed.
Both layouts cost more instructions on every project, so neither is in
this change.

### One inline symbol table entry

A table with a single entry now uses the same record as a larger table.
The symbol already has a fingerprint, so growth no longer has to recover
the full fingerprint from a separate tag. A second entry now needs a
boxed pair. On a 64-bit host the complete table shrank from 32 to 24 bytes.
The 32-bit table remains 20 bytes.

I measured this independently against the literal-sharing build
(`8339a3968`, with a formatting difference). I used the same host,
release profile, fast mode and five projects as above. Each round had
one warmup per mode, three interleaved single-checker runs to count
instructions and five default-checker runs to measure peak RSS and
elapsed time. Output and status matched for all 200 invocations in the
four-build round and all 300 in the six-build round.

In the first round the median changes were +0.03% instructions, −0.10%
peak RSS and −1.58% elapsed. Peak RSS fell on VS Code, XState and Drizzle
and rose 0.08% on each of Webpack and MikroORM. The repeat below measured
−0.03%, −0.27% and −0.62% respectively. The memory differences are small.
VS Code took longer in both rounds. An alternative with a separate
atomic snapshot of the table length and filter increased median RSS by
0.25% and instructions by 0.15%, so I dropped it.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.75 → 69.77 (+0.03%) | 2624.1 → 2616.9 (-0.27%) | 971.0 → 982.8 (+1.22%) |
| xstate-main | 5.31 → 5.32 (+0.10%) | 279.6 → 279.2 (-0.16%) | 126.2 → 126.0 (-0.14%) |
| webpack | 9.34 → 9.33 (-0.04%) | 514.3 → 513.4 (-0.18%) | 166.7 → 159.8 (-4.12%) |
| mikro-orm | 35.57 → 35.55 (-0.04%) | 1749.3 → 1721.8 (-1.58%) | 638.1 → 625.1 (-2.05%) |
| drizzle-orm | 5.26 → 5.26 (-0.03%) | 600.7 → 595.9 (-0.80%) | 165.4 → 164.3 (-0.62%) |

A separate 24-byte type header in the six-build comparison derived
semantic flags from the payload variant and kept short IDs inline.
It preserved unusual flag combinations and larger IDs in an extended
record. Against `723d18454` it saved 1.03% median peak RSS but increased
instructions by 4.17% and elapsed time by 4.03%. Both CPU measures
increased on all five projects. I dropped that layout.

### Reusing mapper storage and deriving keys for pairs of types

The checker can recover the low word of a pair's cache key from the
two immutable constituent IDs. It does this only when the result
reproduces the complete original key. A reduction that changes either
constituent, or returns a non-pair type, can still use the
ordinary key. Replacing a mapping can move it in either direction.
An integration case forces both tables to grow and checks replacements
and shared-graph forks.

On a 64-bit host the body of an indexed access takes 32 bytes, down from
40, and an index takes 16, down from 24. The persistent flag travels
with the borrowed type.

Array mappers keep the original source and target slices. The mapper
already handles lengths two and three directly. For other common lengths
a typed array reference carries the length, leaving a 24-byte secondary
record. Unequal or longer arrays still have both original lengths.
Recycling an inference context can recover its mapper through a
conditional wrapper when it points back to that same context.

Two screens compared these changes separately with the compiler at
`723d18454`, before the inline symbol table change. The first gave the
mapper and type changes a median of −0.76% peak RSS, +0.23% instructions
and −0.78% elapsed time across five projects. The second gave them
−0.96%, +0.31% and −0.64%. The pair cache alone in the second comparison
gave −0.51%, +0.13% and −0.16%. Peak RSS was lower in all five projects
in each comparison. Timings sometimes moved in opposite directions.

In the eight-build comparison, a dictionary of recent value symbol
links reduced peak RSS by 0.50% but added 0.80% instructions and took
0.59% longer. Smaller symbol instances saved 0.85% peak RSS with 1.57%
more instructions. Caching symbol name descriptors raised median RSS
by 0.28%. Expanding the direct substitution probe added 0.01% instructions
and 0.03% peak RSS relative to the shorter probe. Moving the symbol and
alias out of the type header then added 4.62% instructions and took
4.81% longer. I discarded these versions.

Moving the resolved member link to the secondary record for unions
and intersections saved space in the main record. Across three comparisons
against `ce7ffb2f3`, this version used 0.97%, 1.20% and 1.12% less peak
memory. It also took 2.60%, 0.79% and 1.30% longer with 0.43%, 0.35% and
0.39% more instructions. A 512-slot table of recent argument lists
plus delayed copies of alias arguments used 1.31% less memory against
the same control. Instructions rose 0.43% and elapsed time increased
on all five projects. I left those changes out.

Keeping the resolved member link in the main record and retaining
the other changes lowered peak memory in 30 of 35 pairs in one run
and 22 of 25 in another. Median peak RSS fell 0.89% and 0.96%.
Instructions rose 0.07% and 0.03%. Elapsed time increased 0.28% and
1.59%. The comparisons used three single-checker observations and
seven or five default-checker observations after warmup. Diagnostics
and statuses agreed in all 240 and 300 invocations respectively.

Most indexed accesses carry no alias. In a separate instrumented build
the shares were 88.1% on Drizzle ORM, 99.4% on MikroORM and 99.1% on
VS Code. The earlier [packed key experiment](perf-icount-round4.md)
had tried combining several key families. Here a separate table for
each persistent flag value lets the checker represent an unaliased
access by its two full operand IDs in order. Aliases still use the
complete key. The integration case checks operand order, temporary and
persistent flags and alias identity.
The table holds a reference to the type. Lookup and growth read
the IDs from its immutable operands. No extra pair of IDs is stored.

I compared the combined changes with `ce7ffb2f3` twice. Each comparison
used four release builds in fast mode, one warmup per checker count,
three single-checker runs and seven default-checker runs per project.
All 480 invocations matched on output and exit status within their
respective groups.

In the first comparison the median project used 0.42% less peak RSS
and 0.12% more instructions. Elapsed time decreased 0.39%. Peak RSS
was lower in 27 of 35 pairs.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.52 → 70.30 (-0.31%) | 2615.7 → 2607.8 (-0.30%) | 992.7 → 988.9 (-0.39%) |
| xstate-main | 5.34 → 5.36 (+0.35%) | 277.8 → 274.8 (-1.06%) | 128.6 → 127.9 (-0.60%) |
| webpack | 9.15 → 9.15 (+0.01%) | 516.7 → 516.1 (-0.11%) | 158.0 → 154.8 (-2.03%) |
| mikro-orm | 35.77 → 35.81 (+0.12%) | 1702.9 → 1695.8 (-0.42%) | 628.0 → 639.9 (+1.89%) |
| drizzle-orm | 5.28 → 5.30 (+0.28%) | 591.5 → 573.9 (-2.98%) | 166.1 → 166.5 (+0.19%) |

In the repeat peak RSS fell in 30 of 35 pairs, with a lower median
on every project. Across the projects the median change was −1.48%
in peak RSS, −0.12% in instructions and +0.29% in elapsed time.
The memory savings repeated. The timing differences were mixed,
with both runs slower on MikroORM and Drizzle ORM.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.29 → 70.19 (-0.14%) | 2612.9 → 2607.5 (-0.21%) | 972.3 → 953.6 (-1.92%) |
| xstate-main | 5.37 → 5.36 (-0.12%) | 278.4 → 274.3 (-1.48%) | 127.4 → 127.6 (+0.15%) |
| webpack | 9.14 → 9.14 (+0.09%) | 513.1 → 511.4 (-0.34%) | 152.7 → 153.1 (+0.29%) |
| mikro-orm | 35.78 → 35.73 (-0.14%) | 1725.7 → 1697.0 (-1.66%) | 618.2 → 626.4 (+1.34%) |
| drizzle-orm | 5.28 → 5.29 (+0.20%) | 597.8 → 579.1 (-3.13%) | 163.3 → 167.4 (+2.50%) |

The repeat also compared these changes with the original compiler
at `9cb24ea7c20d`. The median project used 0.82% fewer instructions,
22.80% more peak RSS and 11.07% more time.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.34 → 70.19 (-1.61%) | 1876.8 → 2607.5 (+38.94%) | 858.6 → 953.6 (+11.07%) |
| xstate-main | 5.41 → 5.36 (-0.82%) | 223.4 → 274.3 (+22.80%) | 118.9 → 127.6 (+7.25%) |
| webpack | 9.19 → 9.14 (-0.55%) | 442.5 → 511.4 (+15.56%) | 138.5 → 153.1 (+10.59%) |
| mikro-orm | 36.95 → 35.73 (-3.31%) | 1425.0 → 1697.0 (+19.09%) | 554.0 → 626.4 (+13.07%) |
| drizzle-orm | 5.24 → 5.29 (+0.90%) | 463.8 → 579.1 (+24.87%) | 144.3 → 167.4 (+15.94%) |


### Inserting newly constructed unions and intersections

Once a lookup misses, a direct union construction can publish the new
type without searching the same table again. The same holds for an
intersection with no union constituents. In the other case, reducing
the intersection can reenter the checker and insert a result before
returning. That path still looks for an existing entry and replaces it.
Pair lookups skip the table of reduced results while it is empty.

I compared the change with `18620fa7a` using the same release profile,
machine and five pinned projects in fast mode. Each of three rounds
used one warmup per build and mode. The first two used three
single-checker runs for instruction counts and seven default-checker
runs for peak RSS and elapsed time. The last used five and nine runs,
respectively. Each round measured four builds. All 800 invocations
agreed on output and exit status within each project and mode.

The table pools all three rounds by project. The median project used
0.02% fewer instructions and 0.01% more peak RSS. Elapsed time fell
0.80%. Its median went down on four projects in the first round, three
in the second and four in the last. In paired runs, the new version used
fewer instructions in 35 of 55 comparisons, finished faster in 69 of
115 and used less memory in 53 of 115. These are small differences.
On MikroORM the pooled elapsed time rose slightly.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.29 → 70.33 (+0.05%) | 2608.5 → 2608.3 (-0.01%) | 964.7 → 959.0 (-0.59%) |
| xstate-main | 5.34 → 5.35 (+0.12%) | 274.4 → 274.7 (+0.11%) | 127.7 → 126.7 (-0.80%) |
| webpack | 9.13 → 9.12 (-0.12%) | 512.9 → 513.5 (+0.13%) | 156.0 → 153.1 (-1.83%) |
| mikro-orm | 35.66 → 35.65 (-0.02%) | 1693.1 → 1693.3 (+0.01%) | 632.6 → 634.5 (+0.30%) |
| drizzle-orm | 5.31 → 5.31 (-0.07%) | 576.2 → 573.6 (-0.45%) | 167.5 → 165.8 (-1.03%) |

I left out three other changes from the first two rounds. A smaller
conditional type that recovered the outer mapper from a composition
added 0.07% instructions and saved 0.03% peak RSS. Moving common
payloads into the type itself with this layout added 0.67% instructions
and 1.04% elapsed time for a 0.33% peak RSS reduction. Computing the
type variable flags earlier changed all three measures by less than
0.1% on the median project.

The last round also tested a 24-byte syntax node. In an instrumented
build most reads of the node header accessed the kind. This version
kept the kind directly accessible and shared space for less common flags
and IDs with the parent link. Peak RSS fell 1.18% on the median project.
Instructions rose on all five projects and elapsed time rose on four,
with median increases of 1.50% and 1.14%. On webpack even peak RSS
rose 2.76%. The VS Code profile showed extra work accessing flags and
IDs and promoting the parent link. I kept the 32-byte node.

### Reducing the stack used by recursive type mappers

The safe mapper now uses two words and has direct cases for short
arrays. The [previous experiment](perf-instantiate-catchup.md) split
only merges and compositions out of a different representation. Here
the direct cases stay in `map_other`. Inference and the less frequent
mapper variants have separate functions. The arm64 release disassembly
shows a 48-byte stack frame in `map_other`, down from 160 bytes.
The order of substitutions and the point at which an inference is
fixed are unchanged.

I compared this change with `8ba5cd86c` on five projects with
`TSRS_FAST=1`. Six builds rotated through one warmup per configuration,
five measured runs with one checker and seven with the default checker
count. The second round used eight builds, three runs with one checker
and seven at the default. All 900 invocations matched on output and
exit status within each project and configuration.

Pooling the two rounds, elapsed time fell on four projects and rose
1.47% on Drizzle. The median project finished 1.08% faster. Instructions
and peak RSS each changed by at most 0.01% at the median. In paired
runs, 43 of 70 elapsed times were lower, 35 of 70 peaks were lower
and 21 of 40 single-checker runs retired fewer instructions.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.51 → 69.51 (<0.01% lower) | 2607.2 → 2608.2 (+0.04%) | 968.6 → 958.1 (-1.08%) |
| xstate-main | 5.32 → 5.32 (+0.05%) | 274.5 → 274.7 (+0.07%) | 126.2 → 126.0 (-0.21%) |
| webpack | 9.11 → 9.11 (-0.05%) | 513.8 → 512.6 (-0.23%) | 155.2 → 152.8 (-1.55%) |
| mikro-orm | 35.56 → 35.48 (-0.24%) | 1691.6 → 1691.5 (-0.01%) | 637.5 → 629.2 (-1.30%) |
| drizzle-orm | 5.27 → 5.28 (+0.02%) | 575.5 → 574.9 (-0.10%) | 163.3 → 165.7 (+1.47%) |

The first round also included the original compiler at `9cb24ea7c20d`.
The median project still used 21.09% more peak memory and took 9.79%
longer. VS Code's instruction count varied within each round. In the
first round the new version retired about 69.50 billion instructions
twice and 70.56 billion three times.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.21 → 70.56 (+0.50%) | 1878.1 → 2609.1 (+38.92%) | 865.7 → 950.4 (+9.79%) |
| xstate-main | 5.37 → 5.32 (-0.95%) | 223.3 → 274.3 (+22.83%) | 117.2 → 126.5 (+7.90%) |
| webpack | 9.16 → 9.11 (-0.58%) | 439.6 → 512.1 (+16.50%) | 140.0 → 152.2 (+8.75%) |
| mikro-orm | 36.81 → 35.48 (-3.63%) | 1420.8 → 1693.0 (+19.16%) | 569.3 → 632.9 (+11.16%) |
| drizzle-orm | 5.24 → 5.28 (+0.69%) | 475.9 → 576.2 (+21.09%) | 149.1 → 164.1 (+10.04%) |

In the second round I also tried batching small syntax nodes per factory.
It raised peak RSS on four projects, by 0.86% at the median. Reusing a
group slot during checker link creation added 0.19% instructions at
the median, with an increase on all five projects. I left both out.

### Smaller anonymous objects

The checker allocates a common member layout immediately after the
type header. Instantiated anonymous objects need a target and a mapper.
An isolated signature can receive a mapper later. Those two cases and
the specialized object types still reserve both fields. A plain object
now takes 40 bytes instead of 56 on 64-bit targets without shared graph
overlays. The two layouts present the same object and member views.

In a development build checking VS Code, 881,824 of 1,256,053 ordinary
and instantiated object records qualified. At 16 bytes each that saves
13.46 MiB of requested bytes, before counting unused slots. An alternative
stored the member layout directly in the header. It saved 24 bytes per
object and reduced median default peak RSS by 0.92% on seven projects,
but retired more instructions in 27 of 28 single-threaded pairs. Keeping
the same direct payload access across all the structured types avoids
that additional case on member reads.

The baseline was the safe build at `548b951c8`. Both builds used fat LTO,
one code generation unit, full debug information and no stripping on
the same M3 Max with Rust 1.100.1. Each project and mode ran one warmup
per build, then four pairs in alternating order with `TSRS_FAST=1`.
The instructions column uses `--singleThreaded`. Peak RSS and elapsed
use the default checker count. All 440 invocations agreed with the
comparison build on exit status and output.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 69.39 → 69.39 (+0.00%) | 2609.5 → 2592.8 (−0.64%) | 1033.7 → 1093.6 (+5.80%) |
| xstate-main | 5.23 → 5.23 (−0.04%) | 275.1 → 272.8 (−0.86%) | 124.4 → 126.6 (+1.72%) |
| webpack | 9.02 → 9.02 (+0.00%) | 512.4 → 514.2 (+0.34%) | 189.3 → 174.2 (−8.00%) |
| mui-docs | 32.47 → 31.90 (−1.77%) | 1514.9 → 1499.3 (−1.03%) | 1128.4 → 1108.9 (−1.72%) |
| Compiler | 1.44 → 1.44 (−0.03%) | 88.7 → 88.5 (−0.20%) | 67.2 → 66.7 (−0.78%) |
| Compiler-Unions | 2.38 → 2.38 (+0.02%) | 95.5 → 95.4 (−0.05%) | 100.4 → 98.1 (−2.28%) |
| cal-diy | 26.63 → 26.63 (−0.01%) | 1768.1 → 1782.6 (+0.82%) | 711.6 → 711.9 (+0.05%) |
| formbricks-web | 35.50 → 35.49 (−0.04%) | 2000.9 → 1987.7 (−0.66%) | 832.3 → 823.8 (−1.02%) |
| supabase-studio | 36.67 → 36.66 (−0.02%) | 1696.1 → 1682.2 (−0.82%) | 813.2 → 805.6 (−0.93%) |
| t3code-server | 29.87 → 29.86 (−0.03%) | 1824.0 → 1819.0 (−0.27%) | 713.6 → 683.0 (−4.30%) |
| mikro-orm | 35.40 → 35.39 (−0.02%) | 1683.0 → 1696.3 (+0.79%) | 641.0 → 634.6 (−0.99%) |
| next-packages-next | 14.77 → 14.77 (−0.02%) | 668.6 → 662.8 (−0.87%) | 251.3 → 248.3 (−1.19%) |
| next-root | 16.31 → 16.31 (+0.01%) | 546.8 → 545.3 (−0.27%) | 399.0 → 414.0 (+3.75%) |
| storybook | 8.52 → 8.51 (−0.09%) | 489.4 → 485.3 (−0.83%) | 202.0 → 192.8 (−4.56%) |
| nuxt | 8.75 → 8.95 (+2.29%) | 493.1 → 493.3 (+0.04%) | 196.6 → 214.5 (+9.12%) |
| playwright | 6.36 → 6.36 (−0.02%) | 465.3 → 464.4 (−0.20%) | 135.1 → 138.1 (+2.21%) |
| drizzle-orm | 5.20 → 5.20 (−0.00%) | 571.4 → 579.9 (+1.49%) | 164.6 → 167.4 (+1.72%) |
| typeorm | 6.65 → 6.65 (−0.03%) | 273.6 → 273.9 (+0.11%) | 176.7 → 174.5 (−1.25%) |
| date-fns | 3.94 → 3.94 (−0.01%) | 206.6 → 206.2 (−0.19%) | 126.6 → 131.6 (+3.93%) |
| opencode-core | 21.40 → 21.39 (−0.03%) | 2013.1 → 1988.5 (−1.22%) | 951.6 → 917.3 (−3.61%) |
| lobehub | 152.74 → 152.85 (+0.07%) | 6770.4 → 6790.0 (+0.29%) | 4201.2 → 4154.9 (−1.10%) |
| sentry | 70.78 → 70.77 (−0.01%) | 2442.3 → 2436.6 (−0.23%) | 1256.0 → 1207.8 (−3.84%) |

Across project medians, instructions changed by −0.02%, default peak
RSS by −0.22% and default elapsed time by −1.00%. With one thread,
RSS fell by 0.29% and elapsed time rose by 0.37%. RSS fell in 82 of
88 single-threaded pairs and 52 of 88 default pairs. This change
reduces memory. The timings give limited evidence about speed.

Follow-ups on 13 projects added 616 invocations, all with matching
output and status. The Nuxt elapsed increase fell from 9.12% to 1.19%
in 20 more default pairs. On Next.js (`next-root`), the default increase
was 4.12% over another 12 pairs and 0.42% over a further 32. In ten more
serial pairs, instructions rose 3.14% there. Both builds ranged from
16.3 to 17.5 billion instructions. Drizzle’s default peak RSS increased
by 1.49%, 0.88% and 0.61% in the three comparisons (4, 20 and 30 pairs).
The [gap with the original compiler](safe-storage-architecture.md) remains.

### Borrowed member lists and inference storage trials

A layout keeps members in declaration order. Every stored key is the
symbol's own name. On 64-bit targets the fingerprint is already on the
symbol, so the immutable slots can supply the whole property slice.
This also removes a lazy field and a second array. On 32-bit targets
the slots still carry a separate fingerprint and the checker keeps
the cached list.

I tracked the maximum length reached by each populated list of
inference candidates, including reuse across calls. On seven projects,
95.7–99.5% needed only one slot. I tried storing that candidate
in the existing word. A second candidate created a vector, and
clearing the list kept that buffer for reuse. Snapshots borrowed
the types but kept independent lists.

A third experiment gave the checker its own indexed storage for alias
and conditional instantiations. A fork could read a frozen table and
clone it on the first write. Its median single-threaded peak rose on
16 projects and its default peak rose on 15. I kept the existing
tables for those caches.

I compared each change separately against the safe build at
`d1de9e8de`. The four release binaries used Rust 1.100.1, fat LTO, one
code generation unit, full debug information and no stripping on the
same M3 Max. With `TSRS_FAST=1`, each project and mode ran once per
binary for warmup, then four times in a balanced order. Each build
occupied each position once and followed each other build once.
All 880 invocations agreed on output and exit status within their
project and mode.

| Change | Serial instructions | Serial elapsed | Serial RSS | Default elapsed | Default RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Borrow ordered member slots | −0.05% | −0.16% | −0.08% | −0.33% | −0.26% |
| Index per-checker maps | −0.02% | −0.13% | +0.05% | −0.15% | +0.17% |
| Keep the first candidate inline | −0.04% | +0.05% | −0.12% | −0.65% | −0.15% |

Each cell below gives single-threaded instructions, default peak RSS
and default elapsed time in that order. The control uses billions of
instructions, MiB and milliseconds. Other columns give changes
relative to that control. Each value compares medians across runs.

| Project | Control | Borrowed list | Indexed maps | Inline candidate |
| --- | ---: | ---: | ---: | ---: |
| vscode | 69.37 / 2598.4 / 945.1 | −0.04% / −0.46% / +0.38% | −0.02% / −0.06% / +0.09% | −0.08% / −0.37% / −0.37% |
| xstate-main | 5.23 / 273.0 / 126.7 | −0.06% / +0.21% / +0.43% | −0.03% / +0.21% / −0.53% | −0.17% / −0.26% / −0.63% |
| webpack | 9.03 / 513.2 / 155.5 | −0.05% / −1.59% / −0.62% | −0.01% / +0.32% / −0.44% | −0.04% / −1.10% / −2.14% |
| mui-docs | 31.84 / 1477.1 / 1094.8 | +1.17% / −2.78% / −1.71% | +0.01% / +0.40% / −1.03% | +1.94% / −1.29% / −1.68% |
| Compiler | 1.44 / 88.5 / 64.7 | −0.04% / −0.08% / −2.79% | +0.00% / +0.02% / −0.51% | −0.03% / +0.04% / −0.68% |
| Compiler-Unions | 2.38 / 95.4 / 94.7 | −0.08% / −0.50% / +0.72% | +0.02% / +0.13% / +0.06% | +0.01% / +0.11% / −1.69% |
| cal-diy | 26.65 / 1777.0 / 738.1 | −0.13% / +0.06% / −7.83% | +1.00% / +0.37% / +1.10% | −0.14% / −0.31% / −5.80% |
| formbricks-web | 36.01 / 1982.6 / 776.5 | −1.43% / +0.13% / −0.43% | −1.40% / +0.37% / −1.53% | −1.44% / +0.35% / +0.13% |
| supabase-studio | 36.69 / 1688.3 / 822.4 | −0.05% / −0.14% / −1.84% | −0.03% / −0.29% / −1.21% | +0.97% / −0.21% / −1.31% |
| t3code-server | 29.87 / 1826.8 / 701.0 | −0.05% / −0.57% / −0.91% | +0.00% / −0.36% / +0.02% | −0.28% / −1.48% / −1.42% |
| mikro-orm | 35.40 / 1691.5 / 635.3 | −0.06% / −0.74% / −1.36% | −0.03% / +0.04% / +1.37% | −0.04% / −0.15% / −0.37% |
| next-packages-next | 14.77 / 663.8 / 251.5 | −0.03% / −0.34% / +1.44% | −0.00% / +1.17% / −1.32% | +0.01% / +0.50% / +1.69% |
| next-root | 16.34 / 543.9 / 414.1 | −0.02% / −0.22% / +1.08% | −0.01% / −0.09% / +0.42% | −0.04% / −0.18% / +1.76% |
| storybook | 8.52 / 489.6 / 182.0 | −0.06% / −1.43% / −0.95% | −0.03% / −0.14% / −0.29% | −0.03% / −0.59% / −0.84% |
| nuxt | 8.52 / 491.2 / 202.8 | −0.03% / +0.17% / +2.17% | +0.00% / −0.18% / +0.58% | −0.03% / +0.23% / −0.76% |
| playwright | 6.36 / 463.2 / 131.6 | −0.08% / +0.90% / +1.14% | −0.04% / +1.15% / +0.12% | −0.06% / +2.42% / +3.14% |
| drizzle-orm | 5.20 / 568.0 / 166.8 | −0.06% / +2.48% / +0.00% | −0.05% / +1.34% / −0.96% | −0.04% / +0.51% / −0.03% |
| typeorm | 6.67 / 272.9 / 185.2 | −0.08% / −0.39% / −1.22% | −0.04% / −0.61% / −1.98% | −0.06% / −0.15% / −2.85% |
| date-fns | 3.95 / 205.9 / 134.9 | −0.02% / −0.60% / +0.68% | −0.04% / +0.59% / −0.80% | −0.07% / −0.14% / +0.31% |
| opencode-core | 21.41 / 1970.6 / 891.3 | −0.05% / +0.30% / −2.46% | −0.01% / +1.11% / +1.95% | −0.05% / −0.46% / −3.39% |
| lobehub | 152.76 / 6763.0 / 4214.5 | −0.01% / +0.23% / −0.22% | +0.44% / +0.23% / −0.01% | −0.04% / +0.35% / +1.07% |
| sentry | 71.95 / 2432.7 / 1181.0 | −1.67% / −0.31% / +1.20% | −1.62% / +0.01% / +0.06% | −1.66% / −0.12% / +0.48% |

The borrowed list reduced instructions in 79 of 88 single-threaded
pairs. The inline candidate did so in 75. The respective counts for lower
single-threaded RSS were 65 and 69. Default elapsed time was lower
in 49 and 46 pairs. These results support reducing allocation and
instruction count. They do not establish a general speedup.

I repeated cases with a higher median time, RSS or instruction count.
Both variants and the same control ran in all six orders equally often
after warmup. The first repeat covered 17 projects and 840
invocations. Both variants reduced default peak RSS in 131 of 204
pairs, and reduced single-threaded RSS in 43 and 41 of 54 pairs,
respectively. In this selected group the median default elapsed time
rose 0.59% for both, with lower times in 95 and 101 of 204 pairs.
All output and exit statuses agreed with the first comparison.

The entries below use the same metric order. Each row uses just one
mode, so the memory and time in serial rows use one thread. A dash
omits the multithreaded instruction count. Rounds exclude warmups.

| Project | Mode | Rounds | Borrowed list | Inline candidate |
| --- | --- | ---: | ---: | ---: |
| mui-docs | serial | 18 | −0.07% / −0.70% / +0.24% | −0.01% / −0.04% / +0.07% |
| date-fns | serial | 6 | −0.03% / −0.04% / +0.66% | −0.06% / −0.11% / −0.24% |
| date-fns | default | 12 | – / −0.48% / −0.26% | – / +0.32% / −0.45% |
| lobehub | serial | 6 | −0.04% / −0.09% / +0.59% | +0.03% / −0.17% / +0.35% |
| lobehub | default | 18 | – / −0.04% / +1.25% | – / −0.19% / +1.02% |
| vscode | default | 12 | – / −0.26% / +0.60% | – / −0.30% / +1.64% |
| xstate-main | default | 12 | – / −0.30% / +0.15% | – / −0.76% / +0.03% |
| Compiler-Unions | default | 12 | – / −0.25% / −1.09% | – / −0.26% / +0.18% |
| cal-diy | serial | 6 | −0.05% / +0.00% / −0.81% | −0.03% / −0.27% / −0.13% |
| cal-diy | default | 12 | – / −0.45% / +1.16% | – / −0.73% / +0.92% |
| formbricks-web | default | 18 | – / −0.25% / +1.36% | – / −0.18% / +0.58% |
| next-packages-next | serial | 6 | −1.07% / −0.34% / −1.34% | −0.85% / −0.04% / −0.13% |
| next-packages-next | default | 18 | – / −0.09% / +0.40% | – / −0.17% / −0.73% |
| next-root | default | 12 | – / +0.16% / +0.97% | – / −0.06% / +0.87% |
| nuxt | default | 12 | – / +0.36% / −0.34% | – / +0.14% / −1.70% |
| playwright | default | 18 | – / −0.17% / −1.13% | – / +1.13% / +1.32% |
| drizzle-orm | default | 12 | – / +0.39% / +0.40% | – / +0.30% / +1.64% |
| opencode-core | default | 12 | – / −0.13% / +0.64% | – / −0.66% / +0.59% |
| sentry | serial | 6 | −0.06% / −0.19% / +0.82% | −0.04% / −0.23% / +0.18% |
| sentry | default | 12 | – / −0.48% / +0.59% | – / −0.27% / +1.07% |
| supabase-studio | serial | 6 | −0.02% / +0.13% / +0.91% | −0.03% / −0.10% / +0.49% |
| Compiler | default | 12 | – / −0.05% / +0.99% | – / +0.11% / −0.46% |

A longer check repeated 6 of those projects in the same six orders.
All 693 invocations matched again. The entries use the same units
and order as the preceding table.

| Project | Mode | Rounds | Borrowed list | Inline candidate |
| --- | --- | ---: | ---: | ---: |
| playwright | serial | 12 | −0.04% / −0.11% / −0.00% | −0.04% / −0.11% / +0.79% |
| playwright | default | 36 | – / −0.55% / +0.53% | – / −0.48% / +0.99% |
| drizzle-orm | serial | 12 | −0.03% / −0.02% / +0.12% | −0.01% / −0.11% / −0.08% |
| drizzle-orm | default | 36 | – / −0.48% / −0.69% | – / −0.29% / −0.90% |
| nuxt | default | 36 | – / −0.34% / +0.65% | – / +0.08% / +0.25% |
| next-root | default | 24 | – / −0.51% / −0.36% | – / −0.07% / +0.01% |
| date-fns | serial | 18 | −0.03% / +0.00% / +0.28% | −0.03% / −0.08% / +0.25% |
| date-fns | default | 24 | – / +0.14% / −0.48% | – / −0.02% / −0.66% |
| sentry | default | 24 | – / −0.48% / −0.04% | – / −0.25% / +1.86% |

I left the inline candidate experiment out. With the default checker
count, Sentry took 0.48%, 1.07% and 1.86% longer across the three
comparisons. It was slower in 3 of 4, 9 of 12 and 16 of 24 matched
rounds. Its lower peak RSS did not justify that repeated slowdown.

The last repeat used only the borrowed list and the control. The two
binaries alternated first position after warmup. All 184 invocations
matched on output and exit status. Counts in parentheses show how
often a measurement fell in a matched pair. Percentages compare
the two medians.

| Project | Mode | Pairs | Instructions | Peak RSS | Elapsed |
| --- | --- | ---: | ---: | ---: | ---: |
| lobehub | serial | 12 | +0.39% (6) | −0.09% (12) | −0.28% (7) |
| supabase-studio | serial | 16 | −0.05% (8) | −0.06% (12) | −0.65% (9) |
| nuxt | default | 48 | – | −0.59% (29) | +0.07% (24) |
| sentry | serial | 12 | −0.10% (9) | −0.20% (10) | +0.20% (8) |

Across the first run and the three repeats, the borrowed list reduced
single-threaded instructions in 172 of 224 pairs and default peak RSS
in 329 of 520. The median paired change in serial instructions was
negative for every project. The +0.39% instruction result on LobeHub
in the last repeat split evenly by pair. On Nuxt, the single-threaded
peak rose in all four original pairs. With default checkers Nuxt took
longer in 58 of 100 pairs. Its median paired time rose 3.14% when the
control ran first and fell 1.14% when it ran second. The last 48 pairs
split evenly. I kept the borrowed list for the allocation and instruction
savings. The time difference remains uncertain.
