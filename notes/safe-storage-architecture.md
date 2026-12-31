# Why the safe compiler uses more memory and time

At `548b951c8`, the [safe storage migration](safe-storage-results.md)
had removed all handwritten unsafe sites. The performance goal remains open.
Against `9cb24ea7c`, every [catalog project](../bench/projects.json) took
longer and had a higher peak RSS. The median changes were **+8.52% elapsed**
and **+19.78% peak RSS**. Instructions fell 1.75%, but cycles per instruction
rose 11.75%. An instruction count alone would have given the wrong answer.

## What caused the memory increase?

The compiler still expects to follow a link without supplying its owner.
The old `P<T>` used a four-byte offset into a reserved address range.
The current [handle](../crates/tsrs_core/src/ptr.rs) stores a borrow.
On this machine a link to a sized record takes eight bytes. A
[typed header](../crates/tsrs_core/src/ptr/record.rs) can also need an
explicit reference to its adjacent payload. A node and a type each grew
from 24 to 32 bytes. An ordinary symbol with its declaration data grew
from 32 to 56 bytes. Instantiated symbols that share data take 24 bytes.

The four configurations below separate retaining files, changing the
pointer and allocation backend, and the rest of the migration.

| Build | Configuration |
| --- | --- |
| A | Original with its normal leaf policy |
| B | Same executable with `TSRS_FREE_LEAVES=0` |
| C | Original with `--features tsrs_core/plain-ptrs` and `TSRS_FREE_LEAVES=0` |
| D | Safe compiler with `TSRS_FREE_LEAVES=0`, equivalent to its ordinary policy here |

| Default checkers, 22 projects | Peak RSS | Elapsed | Instructions | Cycles per instruction |
| --- | ---: | ---: | ---: | ---: |
| A → B | +0.69% | −0.03% | −0.09% | −0.06% |
| B → C | +24.41% | +1.66% | −3.15% | +4.44% |
| C → D | −5.39% | +6.82% | +1.36% | +6.15% |
| A → D | +19.78% | +8.52% | −1.75% | +11.75% |

B → C changes the allocator along with pointer width. Together they
explain most of the rise in resident memory. C → D saved memory on 18
projects, but took longer on all 22. Each entry is the median of the
project ratios for that pair of builds. Adding the percentages
cannot reproduce the overall change.

A separate comparison of `TSRS_FREE_LEAVES=stats` and `keep,stats` on the
original measured the cost of keeping eligible files with tracking on in
both runs. The median cost was 0.25% of peak RSS. VS Code was an exception.
Retaining 2,289 leaf regions added 300 MiB. Only memory was used from
that comparison because other work overlapped it.

## When did the slowdown start?

A second experiment kept early file release off throughout. It used
XState, webpack, VS Code, MikroORM and Drizzle. The two intermediate
builds still used compressed handles and unsafe code. The first includes
the initial four migration commits, which changed record access, field
synchronization, parser speculation, cached views and host lifetimes.
The second binds compressed handles to the lifetime of their graph.

| Against B | Handle | Default RSS | Default elapsed | Serial RSS | Serial elapsed | Serial instructions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `691eef8b7` | 4 B | −1.19% | +5.97% | −1.59% | +4.18% | +1.26% |
| `6b373c292` | 4 B | −5.02% | +6.68% | −4.16% | +4.44% | +3.27% |
| `548b951c8` | 8 B | +19.95% | +12.48% | +18.89% | +9.30% | −0.67% |

The first checkpoint was slower in all 20 single-threaded pairs and 19
of 20 default pairs. These revisions bundle changes, so they do not
isolate the cost of atomic ordering. They do show that restoring compact
handles alone would leave a substantial part of the slowdown unexplained.

In a separate run with `--singleThreaded`, D took 8.81% longer than C
at a median RSS difference of +0.24%. All 20 pairs took longer. With
`--checkers 1` and extended diagnostics, the VS Code check phase went
from 5,056 ms in A to 5,588 ms in D, with the same 2,238,108 types and
3,172,963 instantiations. Four projects had matching counts. MikroORM
created 12 more types and performed 60 more instantiations.

With `--singleThreaded --noCheck`, D already used 24.85% more memory
than A but took only 4.14% longer. That mode still loads and binds files.
Subtracting these peaks from full-run peaks would mix different lifetimes.

On XState with one checker, three Xcode CPU Counters recordings per
configuration showed two effects. From B to C, L1 data load misses per
1,000 speculative load operations rose 16.1%. From C to D, load operations
rose 7.3% and misses per 1,000 operations rose 1.9%. Instruction cache
demand misses rose 15.6% in the second comparison. These events cover
the process. They cannot assign a time cost to a particular field.

## When did the extra space get used?

On the original compiler, the B → C change increased used thread arena
space at check end by **31.48%** on the median project. On 21 of 22
projects most of the difference accrued between starting the checker
pool and finishing the pass. The median share in that interval was
**77.77%**. The interval also includes forcing deferred syntax lists.

| Project | Extra MiB at parse end | Extra MiB at check end | Share after parse | Increase in peak RSS, MiB |
| --- | ---: | ---: | ---: | ---: |
| vscode | 166.60 | 446.20 | 62.7% | 538.91 |
| mui-docs | 25.35 | 315.60 | 92.0% | 375.52 |
| mikro-orm | 21.25 | 325.65 | 93.5% | 401.43 |
| date-fns | 10.05 | 18.65 | 46.1% | 28.49 |
| lobehub | 128.45 | 1192.80 | 89.2% | 1494.19 |

These are additional runs with `TSRS_MEM_SPLIT=1`, four pairs per project
in alternating order, default checkers. The first pair also printed the
allocator statistics. All 176 runs matched on output and status. Some
overlapped builds, so only arena cursor positions are used. Each cursor
counts space handed out, including padding. The last column comes from
the separate release comparison above. The median ratio of the two
increases was 81.12%. The arena total and peak RSS can refer to
different times. Their difference cannot measure allocator waste.

The safe compiler now allocates its private chunks through the global
allocator. To test how much this changes the earlier findings about page
release, I ran D with `MIMALLOC_PURGE_DELAY` unset, zero and −1 on the
five projects in the historical comparison plus Supabase Studio and
MUI Docs. The executable reported 1,000 ms when unset. All six orders
ran per project after warmups with the default checker count. All 147
results matched. Immediate release changed median peak RSS by +0.03%
and elapsed time by +1.09%. Disabling release changed them by +0.03%
and −0.66%. Neither policy recovered the memory difference. This control
cannot test unused space inside live allocations.

## Can the checker skip shared reads and list copies?

A read of a mutable table increments a shared borrow counter and
decrements it when the guard drops. Even a name that the table can
reject using its existing 32-bit filter goes through that protocol.
In separate instrumented development runs, symbol tables accounted for
68–95% of the read guards on the seven projects above.

Where the compiler reads a table and where it creates the table answer
different questions. On Supabase Studio, building spread tables took
0.30 million reads. Tables originating at that site received 18.03
million lookups with precomputed name hashes. Across the seven projects,
four constructors accounted for 49–73% of those lookups. They build the
members of object literals, spreads, mapped types and instantiations.
The trace saw no later mutation after a hashed lookup on those tables.
A design relying on that property must enforce it when publishing a map.

Two release experiments used D as the baseline. Both matched on output
and status in every pair, including warmups. The table gives the median
project changes. Each experiment had four measured pairs with one thread.
The last two columns use the default checker count.

| Experiment | Projects | Serial instructions | Serial elapsed | Serial RSS | Elapsed | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Check a copy of the filter before taking a guard | 7 | −0.02% | −1.56% | +0.42% | −1.10% | −0.24% |
| Borrow an ordered prefix of an input mapper’s targets | 22 | −0.03% | +0.21% | −0.13% | −0.25% | −0.17% |

The first used six default pairs. It grew each table from 24 to 32 bytes.
Serial RSS rose in all 28 pairs. The second used four default pairs.
Although it avoided both temporary and permanent list copies on a match,
serial elapsed time rose in 48 of 88 pairs. I left both changes out.

## How often can a member table supply the property list?

A lookup by name and an iteration in declaration order can use the same
storage. That requires the original slots to remain stable. An alias may
reenter the checker while it collects the named properties. A type can
also publish a different table while resolving a recursive base type.

I measured four kinds of privately built maps in a development build.
On the seven projects, **77–94%** of publications met all of these
conditions at the point of measurement.

* The layout was new, with no calls, constructors or index signatures.
* Each key matched its symbol's name.
* Filtering and sorting produced exactly the same symbols in the same order.

On VS Code, 349,726 of 371,282 publications qualified. Counting 24 bytes
for a separate member record and eight per property slot gives 16.24 MiB
of potential savings. I also counted writes to the separate table used
to diagnose overwritten object literal properties. On VS Code, 818,019
of 825,858 writes had no later spread to read them.

Three release experiments compared against D. Each ran four serial
and six default pairs per project after warmups. All 504 invocations
matched their comparison build on output and exit status. The last
two columns use the default checker count.

| Experiment | Serial instructions | Serial elapsed | Serial RSS | Elapsed | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Publish privately built maps for read-only lookup | −0.09% | +0.03% | −0.07% | +0.19% | −0.11% |
| Skip writes with no later spread | −0.07% | −0.41% | +0.00% | +0.18% | +0.19% |
| Reuse the slots after comparing with a sorted vector | +0.15% | +0.26% | −0.83% | +0.16% | −0.79% |

The last implementation published the map before resolving aliases.
It switched to a full record if recursive writes occurred. It reduced
peak RSS in all 28 serial pairs and 31 of 42 default pairs, but used
more instructions in 24 serial pairs. The temporary vector and a second
pass comparing slots still cost work. I left these versions out.

### A declaration difference that predates the migration

While checking the order of inferred properties, I compared the pinned
Go compiler with A and D on this input.

```ts
export const data = { "\u007fbar": 1, visible: true };
```

With `--strict --target es2022 --module esnext --declaration
--emitDeclarationOnly`, Go emitted both properties. A and D emitted
only `visible`, with and without `TSRS_FAST=1`. Go reserves names that
start with byte 0xFE. The [Rust representation](../docs/AST.md) uses
U+007F, which can also begin a user name. This case is separate from
the performance comparisons.

## Can denser symbol storage save time as well as memory?

Seven public projects allocated 13,587,156 symbol owners in an
instrumented run. The first version of a shared slot could hold a
parent or a single declaration. On Drizzle alone it allocated 479,917
extra records for lists without a parent. The release trial kept those
lists in the slot. Its ordinary owner was 48 bytes, down from 56, with
a separate record when both links were present. Property copies could
share that immutable record.

This saved memory in 26 of 28 single-threaded pairs, but the extra work
distinguishing cases raised instructions in 26. With the default
checker count all seven elapsed medians rose. A separate trial reused
table slots for properties in matching order and computed the hash
and alias decision just once per insertion. It saved memory in
all 28 serial pairs but took longer on five projects with the default
checker count. I kept both changes out.

| Trial | Serial instructions | Serial elapsed | Serial RSS | Elapsed | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Share a declaration or parent slot | +0.84% | +1.18% | −0.50% | +1.93% | −0.35% |
| Reuse completed slots and the insertion hash | +0.04% | +0.24% | −0.85% | +0.73% | −0.75% |

These comparisons used D, the same seven projects, four serial pairs
and six default pairs after warmups. All 336 invocations agreed on
output and exit status within their comparison.

I also tried to move the filter outside the read guard without growing
the 24-byte symbol table. Storing an inline borrow or an owned buffer
in one tagged word required a destructor for the word. Rust rejected
that version because the destructor could still access the graph when
its storage was being dropped. There are no timing results for it.

## Is finding the worker on allocation a major cost?

I tried 32-slot batches for conditional types, type parameters, mapped
types and indexed access types. These constructors already use private
arena space. A batch needs the worker's storage only on refill. It can
leave up to 31 unused slots per kind per checker.

In the same seven-project comparison against D, single-threaded elapsed
time fell 0.97% and was lower in 20 of 28 pairs. Serial instructions
and RSS each changed by less than 0.01% on the median project. With
default checkers, median elapsed time increased 0.19% and peak RSS
increased 0.04%. All 168 invocations agreed on output and exit status.
On MikroORM, which allocates over a million conditional types, serial
instructions went from 35.400 to 35.379 billion. This does not explain
the original gap. I kept the existing allocation policy.

## Do copied property lists survive until peak memory?

A lazy member layout already stores one symbol per property
in insertion order. On 64-bit hosts, each occupied slot has the same
type as a property list entry. A checker can borrow that slice without
a pass to compare or sort the symbols. On 32-bit hosts the slots carry
other data, so the implementation keeps the separate list.

I compared three versions with `d1de9e8de` on the same seven projects.
All three borrow the ordered list. One also grouped consecutive inherited
properties by origin, splitting groups when a private or shadowed member
interrupted the run. The other shared a reference-counted index between
layouts with matching name fingerprints in the same order. Lookups still
checked the full name. Each compiler ran once to warm up and four times
in a balanced order per project and mode. All 280 invocations matched
on output and exit status within their group.

| Change | Serial instructions | Serial elapsed | Serial RSS | Default elapsed | Default peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Borrow the list | −0.05% | +0.06% | −0.06% | +0.04% | −0.19% |
| Also group inherited properties | +0.04% | +0.26% | −0.19% | −0.11% | −0.41% |
| Also share the index | −0.07% | −0.14% | −0.18% | −0.09% | −0.09% |

Borrowing alone reduced serial instructions in 26 of 28 pairs.
Grouping inherited properties increased serial elapsed time on five
projects. Sharing the index reduced default peak RSS by 1.83% on MUI
Docs but increased it by 1.61% on Drizzle, with an increase on Drizzle
in all four pairs.

I then switched copying on and off in the same development executable
on MUI Docs, four times each. Each worker reported its arena cursor,
bytes of lists first copied and process RSS every eight work items and
when it finished its queue. The median sum of workers' final arena
usage fell from 551.4 to 522.2 MiB. Workers copied 31.8 MiB of lists
in total in the median copying run. At the highest sampled RSS, the
last reports from workers still processing files accounted for just
3.9 MiB of those lists. Thirteen of fourteen workers had finished
in seven runs, and eleven had finished in the eighth. A queue finishing
does not measure how many pages the allocator retained. These samples
show why a reduction in total allocations can overstate the change in
peak RSS.

## Does a separate table per generic target pay off?

The control at `d1de9e8de` stores a hash set behind a borrow guard in
each generic target. Two prototypes moved the sets to the checker. Both
used the type's existing arguments for exact equality, kept the lookup
hash on a miss and let a fork read frozen entries without modifying
them. One created a table only on the first distinct argument list for
a target. The other used one table per checker, including the target
in each key.

| Storage | Serial instructions | Serial elapsed | Serial RSS | Default elapsed | Default RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Table per active target | −0.044% | +0.24% | −0.004% | −0.02% | −0.14% |
| Table per checker | −0.045% | +0.38% | −0.008% | −0.64% | −0.26% |

The seven-project comparison ran all six orders in each mode after a
warmup. Output and exit status matched in all 294 invocations. The
per-target version reduced median instructions on every project but
increased default peak RSS on MUI Docs by 1.48%, with five of six pairs
higher. The combined table took longer in serial mode on six projects.
Neither change went into the compiler.

A separate instrumented run of the per-target version counted tables
at worker exit and checked the size of each table at lookup time. The
last column counts hits in tables holding at most two entries as a
share of all requests, including misses and direct answers from a
target before it gets a table.

| Project | Tables at exit | At most two entries at exit | Requests | Hits in small tables |
| --- | ---: | ---: | ---: | ---: |
| xstate-main | 1,913 | 613 | 208,358 | 1.00% |
| webpack | 6,167 | 3,309 | 362,146 | 6.48% |
| vscode | 60,836 | 50,695 | 1,651,771 | 23.48% |
| mikro-orm | 8,769 | 3,519 | 1,324,896 | 1.67% |
| drizzle-orm | 2,948 | 627 | 448,214 | 1.54% |
| supabase-studio | 9,185 | 3,680 | 1,030,608 | 0.54% |
| mui-docs | 6,830 | 1,187 | 781,926 | 0.24% |

VS Code had both a large number of small tables and frequent hits in
them. On each of the other six projects those hits accounted for less
than 7% of requests. Allocating fewer small tables alone would leave
most lookups on the same path.

## How often do union and intersection fields coexist?

A union or intersection has a link to its resolved members and another
to an optional record of additional fields. I tracked writes to both
links and to the two property caches in those fields. In these seven
development runs, 2,939,343 records out of 4,297,616 used neither link.
Only 1,399 used a member layout without the extra record. The ordinary
and unaugmented property caches coexisted on 4,130 records.

| Project | Records | Neither | Layout only | Layout and tail | Both caches | Layout saving, MiB | Cache saving, MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 101,809 | 65,765 | 66 | 683 | 31 | 0.50 | 0.27 |
| webpack | 115,617 | 87,828 | 117 | 2,336 | 76 | 0.66 | 0.21 |
| vscode | 392,050 | 302,157 | 567 | 597 | 42 | 2.27 | 0.68 |
| mikro-orm | 1,872,460 | 1,284,276 | 71 | 14,861 | 3,156 | 9.79 | 4.44 |
| drizzle-orm | 404,322 | 243,854 | 50 | 1,034 | 110 | 1.86 | 1.22 |
| supabase-studio | 552,458 | 357,335 | 145 | 4,669 | 255 | 2.72 | 1.48 |
| mui-docs | 858,900 | 598,128 | 383 | 19,490 | 460 | 4.54 | 1.98 |
| Total | 4,297,616 | 2,939,343 | 1,399 | 43,670 | 4,130 | 22.35 | 10.29 |

The last two columns model requested bytes on a 64-bit host.
Moving the layout link to the optional record saves eight bytes
when neither is used. A layout alone now needs the rest of that
record, 56 bytes for a union or 48 for an intersection. Giving the
caches one slot saves eight bytes per existing secondary record.
The 4,130 records with both caches each need another 16-byte pair.
The two estimates are independent. They exclude padding between
allocations and cannot predict a change in peak RSS or elapsed time.

I recorded each allocation before exposing its payload, then
accumulated the fields used over that allocation's lifetime. When a
later allocation reused the same address I counted the two records
separately. There were 1,428 such reuses on MUI Docs. All seven runs
used fast mode with the default checker count and produced the same
output and exit status as the uninstrumented compiler.

## How much do instantiated symbols have in common?

An instantiated symbol keeps independent flags and identity but shares
the declarations of the original. In seven fast-mode runs I counted
9,460,347 creations. Just the instantiated flag was set at creation
9,324,299 times. No later write to the checker flags of one of these
instances appeared in the trace. The interface still supports independent
writes. I checked that all seven runs produced the same output and exit statuses as the
uninstrumented executable.

| Project | Instances | Cache hits | Hit rate | Est. saving, MiB | Value links | Both fields |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 272,571 | 249,882 | 91.7% | 1.15 | 441,268 | 245,403 |
| webpack | 646,522 | 584,248 | 90.4% | 3.10 | 1,105,824 | 672,184 |
| vscode | 1,642,125 | 1,440,870 | 87.7% | 7.52 | 4,838,796 | 2,053,137 |
| mikro-orm | 2,693,364 | 2,526,597 | 93.8% | 16.33 | 4,447,549 | 2,299,105 |
| drizzle-orm | 1,039,060 | 1,005,128 | 96.7% | 6.74 | 1,635,991 | 1,292,880 |
| supabase-studio | 1,515,665 | 1,376,208 | 90.8% | 7.97 | 3,810,152 | 1,655,376 |
| mui-docs | 1,651,040 | 1,409,134 | 85.3% | 6.65 | 4,828,934 | 2,717,887 |
| Total | 9,460,347 | 8,592,067 | 90.8% | 49.46 | 21,108,514 | 10,935,972 |

I simulated a 4,096-entry direct-mapped cache on each worker. The
address of the original selected a slot. A hit required the same
address and checker flags. The estimate saves eight bytes per instance
and spends 24 per miss and 32 KiB per checker, allowing for 13 checkers
per project. A real implementation must also distinguish storage graphs.
A worker can run more than one checker. The count describes address
reuse on that worker. It cannot establish whether an allocation could
actually be shared or when it would hit peak RSS.

I also counted the entries in the checkers' value symbol stores at
worker exit. Of 21,108,514 entries, 10,935,972 had both a resolved type
and another field. Giving each entry one eight-byte word and allocating
a separate 16-byte pair whenever both are needed would cost at least
5.82 MiB more across the seven projects, before accounting for any
earlier promotions. I kept the hot resolved type directly accessible.

## Do anonymous objects need a mutable member table?

The checker instantiates the properties of an anonymous object before
publishing its members. On the same seven projects, 184,383 of 184,477
nonempty tables held the named properties in exactly the same order.
For this count every member had to be a value under its own non-reserved
name, with the same name and first declaration as its source. All 48,548
one-entry tables passed. Of those, 46,679 had no call or construct
signatures and no index infos.

| Project | Tables | Same order and names | One entry | Lookups of one entry | Misses of one entry | Miss rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 12,238 | 12,238 | 3,147 | 96,321 | 84,790 | 88.0% |
| webpack | 5,433 | 5,369 | 427 | 1,608 | 1,332 | 82.8% |
| vscode | 14,343 | 14,313 | 3,602 | 21,969 | 18,189 | 82.8% |
| mikro-orm | 32,958 | 32,958 | 15,217 | 1,281,832 | 1,220,765 | 95.2% |
| drizzle-orm | 74,668 | 74,668 | 5,962 | 44,857 | 25,838 | 57.6% |
| supabase-studio | 34,761 | 34,761 | 16,649 | 5,135,881 | 3,027,679 | 59.0% |
| mui-docs | 10,076 | 10,076 | 3,544 | 15,367,890 | 15,278,605 | 99.4% |
| All | 184,477 | 184,383 | 48,548 | 21,950,358 | 19,657,198 | 89.6% |

The one-entry tables accounted for 21,950,358 of the 30,436,137
subsequent hashed lookups recorded on matching tables. Skipping a read
guard on a miss could help MUI Docs, but the table representation matters
for other projects too. Omitting just those 48,548 table headers would
save 1.11 MiB across the seven runs, before any later materialization.
This is primarily a candidate for reducing lookup time.

The development build tracked a table's address on the worker that
published it, ending the count on worker exit or registration of another
table at that address. I recorded no calls to the instrumented mutation
methods on the matching tables after publication. This cannot establish
immutability. It excludes reads by other workers and iteration without
a hashed lookup. All seven runs used fast mode and the default checker
count. Output and status matched the control.

## Which savings held up in release builds?

I compared three independent changes to `d1de9e8de`. The first
borrowed a single declaration or reused a pair in the same order.
In an instrumented Drizzle run, a 64-entry table found 431,581 exact
matches among 437,274 pairs. The second moved the member layout of a
union or intersection to its optional record. A tagged link distinguished
these two cases from ordinary member layouts. The third shrank an
instance from 24 to 16 bytes and shared a 24-byte record across symbols
with the same owner, graph and checker flags. A flag change detached
the instance from the shared record.

| Change | Serial instructions | Serial elapsed | Serial RSS | Elapsed | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reuse one or two declarations | −0.02% | −0.63% | −0.06% | −0.15% | +0.07% |
| Move member layouts to the optional record | +0.48% | +0.62% | −0.15% | +0.61% | +0.07% |
| Share instance descriptors | +1.68% | +2.16% | −0.33% | +1.30% | −0.39% |

Smaller instance headers reduced peak RSS in all 28 serial pairs.
The cost of reading and building their descriptors outweighed that
benefit. Both serial and default elapsed medians rose on all seven
projects. Moving the layout also cost more instructions in 25 of 28
pairs. I excluded both experiments. Reusing declarations lowered
median instructions on all seven projects, with only a small change
on most of them. This comparison does not establish a speedup.

These are medians of project changes on the seven inputs above.
Each build warmed up once per project and mode. I rotated the four
builds in the same order as the historical comparison below, using
four measured rounds per mode. The 280 invocations matched on output
and exit status within each project and mode.

## Which type fields would move off the common path?

A plain object could keep its eight-byte layout directly in the type
header. An earlier version needed an extra decision on every member
lookup because it changed only plain objects. I counted calls to the
accessors to evaluate moving the layout of every structured type to
one offset. The symbol and alias would then live in the old layout
slot of each structured payload. The plain object would still have
room for both in its header.

| Project | Member layout | Of which plain | Name reads moved | All name reads | Plain objects |
| --- | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 7,392,130 | 2,748,248 | 3,333,220 | 6,274,038 | 70,619 |
| webpack | 10,372,574 | 4,883,870 | 4,919,704 | 9,593,993 | 103,514 |
| vscode | 54,537,111 | 24,062,712 | 23,467,780 | 47,120,160 | 883,940 |
| mikro-orm | 51,889,461 | 12,474,823 | 43,479,820 | 77,536,110 | 168,980 |
| drizzle-orm | 10,179,623 | 2,059,314 | 8,194,815 | 18,654,966 | 20,879 |
| supabase-studio | 91,217,956 | 44,937,806 | 38,609,775 | 79,343,485 | 442,932 |
| mui-docs | 112,048,273 | 21,422,812 | 69,323,724 | 100,299,893 | 246,568 |
| All | 337,637,128 | 112,589,585 | 191,328,838 | 338,822,645 | 1,937,432 |

I counted calls in a separate development build at the default checker
count in fast mode. The first column of counts includes successful
projections to a structured type, including projections used just to
test its kind. The third counts the calls to symbol and alias accessors
on structured types other than plain objects. Counts include reads of
empty fields. The release compiler can combine or eliminate loads, so
the counts describe field access at the source level. All seven
runs matched the release control on status and output.

At eight bytes apiece the 1,937,432 plain objects would account for
14.78 MiB across the seven runs. In the same runs 200,621,453 of
267,939,785 name searches missed. This wider count includes insertion
checks and searches in immutable maps. Those searches do not all
acquire a shared borrow guard.

## Would a region save space for growing symbol tables?

A 16-byte table could hold a filter and an inline entry. Larger
tables would need a borrow counter alongside their entries. I modeled
moving the entries into the checker region and keeping each old buffer
when the table grows. Even with an eight-byte saving on every table
that ends empty or with one inline entry, this would increase the
bytes allocated on all seven projects.

| Project | Tables | Ended inline | Old buffers | Old MiB | Net extra MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 195,466 | 110,970 | 36,974 | 1.40 | 0.55 |
| webpack | 193,947 | 73,691 | 84,741 | 3.16 | 2.60 |
| vscode | 1,489,136 | 490,014 | 650,828 | 21.73 | 17.99 |
| mikro-orm | 488,234 | 215,097 | 239,720 | 12.01 | 10.36 |
| drizzle-orm | 229,832 | 70,013 | 173,246 | 7.52 | 6.99 |
| supabase-studio | 972,127 | 474,168 | 327,429 | 13.31 | 9.69 |
| mui-docs | 626,400 | 304,237 | 232,997 | 10.62 | 8.30 |
| All | 4,195,142 | 1,738,190 | 1,745,935 | 69.75 | 56.49 |

I tracked table creation and capacity changes at the end of each
mutable borrow. The model gives an eight-byte saving for a 24-byte
header and adds eight bytes for a counter on each out-of-line buffer.
The two charges cancel on a table that ends with a buffer. Each
discarded buffer costs eight bytes per slot plus eight for the counter.
Of the 1,745,935 discarded buffers, 955,425 held two slots. The
13.26 MiB saved on inline tables would cover less than a fifth of the
69.75 MiB retained in old buffers.

These are sums over the run. A temporary table may die well before
peak RSS. I omitted changes within a borrow, growth inside the indexed
representation and allocator rounding. The instrumented development
build matched output and exit status in fast mode with default checkers.
The filter ruled out 94,673,107 of 162,349,512 name queries. Keeping
that early return cheap matters even when storage changes.

## Which temporary mapper slots can be reused?

I counted mapper constructions, escapes into other records and
returns to the pool. Each checkout starts a new interval even when the
address is reused. Of 20,061,251 observed constructions, 9,022,985
escaped and 10,416,254 returned to the pool. For the remaining 622,012
I observed neither event on the allocating thread.

| Project | Object maps | Retained | Member maps | Alias maps | Defaults | Markers |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 82,407 | 81,977 | 54,820 | 9,739 | 1,294 | 6,876 |
| webpack | 241,669 | 240,616 | 84,191 | 9,370 | 12,808 | 3,615 |
| vscode | 400,572 | 397,404 | 370,120 | 11,528 | 12,192 | 8,333 |
| mikro-orm | 858,593 | 855,791 | 251,458 | 30,294 | 34,055 | 12,628 |
| drizzle-orm | 329,135 | 328,583 | 140,394 | 13,585 | 22,503 | 12,052 |
| supabase-studio | 541,391 | 540,572 | 233,672 | 73,988 | 11,501 | 12,024 |
| mui-docs | 205,154 | 205,053 | 203,653 | 27,799 | 6,910 | 4,156 |
| All | 2,658,921 | 2,649,996 | 1,338,308 | 176,303 | 101,263 | 59,684 |

The first two counts cover object instantiation and the mappers
that escaped from that site. All 1,338,308 mappers created during
object member resolution escaped. Those mappers need to keep their
target lists. The checker can still avoid building a temporary vector
when appending the receiver to the list.

At the three sites on the right I observed no escapes or returns.
Those sites account for 337,250 construction events, including 78,907
two-argument aliases. The count covers simple, merged, composite,
array and array-to-single constructors. It excludes dedicated short
conditional slots and inference mappers. The probe counts the first
escape recorded by the checker, including through a parent mapper.
These counts alone cannot justify reuse. The consumer must have finished,
and any retained mapper must be marked before the pool accepts it.

## How many member records need signatures?

A member record holds a link to a table, an ordered property
list and a third word for signatures and index information. The third
word was empty on 127,929,081 of 150,265,120 reads of a member link
with a record present. A common prefix could keep the first two
fields at the same offset in both layouts.

| Project | Records | Initially plain | Added later | Modeled saving, MiB |
| --- | ---: | ---: | ---: | ---: |
| xstate-main | 120,842 | 85,982 | 84 | 0.65 |
| webpack | 171,624 | 80,366 | 3,227 | 0.54 |
| vscode | 1,156,675 | 605,486 | 26,690 | 4.01 |
| mikro-orm | 484,588 | 260,219 | 5,591 | 1.86 |
| drizzle-orm | 142,415 | 113,105 | 1,316 | 0.83 |
| supabase-studio | 728,817 | 534,080 | 1,211 | 4.05 |
| mui-docs | 356,913 | 277,043 | 238 | 2.11 |
| All | 3,161,874 | 1,956,281 | 38,357 | 14.05 |

The estimate saves eight bytes on each record that starts plain and
charges a new 24-byte record whenever a write requests signatures or
index information while that field is empty. It counts each such write
even if the field had been cleared earlier. A single call stored without a
member record is already compact and stays out of the count.

As with the mapper counts, these are cumulative events in a separate
development build. They exclude slab rounding and list descriptors.
The seven fast-mode checks with the default checker count matched the
control on diagnostics and exit status. Peak RSS needs a release run.

## Does removing a table or sharing its keys pay off?

A release comparison against `d1de9e8de` used three independent changes.
All 280 runs agreed on output and status by project and mode.
The first shared name descriptors among symbols, keeping 4,096 recent
spellings per worker. The second combined candidate insertion with the
duplicate check and copied short inference lists onto the stack.
The third kept a single instantiated member in the layout until a caller
requested the table.

| Trial | Serial instructions | Serial elapsed | Serial RSS | Elapsed | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Share spellings | +0.38% | +1.49% | −0.93% | +1.09% | −0.48% |
| Inference snapshots | −0.04% | +0.10% | −0.14% | +0.13% | −0.18% |
| One named member | +0.14% | +0.50% | +0.01% | −0.02% | −0.01% |

Sharing names lowered peak RSS in all 28 serial pairs and 22 default
pairs. It raised serial instructions on every project and default
elapsed time on six. A single inline member also raised instructions on
all seven projects. I excluded both. The inference change lowered peak
RSS in 23 of 28 default pairs. In Supabase Studio two serial runs took
36.66 billion instructions and two took 37.75–37.76 billion. The four
control runs ranged from 36.68 to 36.70 billion.

## What did moving the fields cost?

Three additional release builds used the same control, projects and
four-order schedule. One kept the member layout at a fixed offset in
the type header and displaced symbol and alias fields. Another let
two property caches share a slot until both were populated. The last
removed an unused origin field from synthetic property records while
keeping that field on mapped properties.

| Trial | Serial instructions | Serial elapsed | Serial RSS | Elapsed | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Member layout in header | +0.95% | +1.16% | −0.16% | +1.10% | −0.23% |
| One slot for two caches | +0.05% | +0.31% | −0.08% | +0.95% | −0.36% |
| Smaller synthetic property | +0.00% | +0.09% | +0.05% | +0.12% | −0.03% |

Moving the layout raised default elapsed time on all seven projects.
Sharing the cache slot lowered serial peak RSS in 24 of 28 pairs but
took longer in 19 default pairs. The smaller property record had little
effect outside MUI Docs. There, serial peak RSS fell 0.58% and default
peak RSS fell 0.40%, with default elapsed time up 1.74%. The totals
cover 280 runs including warmups. Outputs and exit statuses agreed
within each project and checker count.

## How much state does a lazy member lookup need?

The checker consults the base list when resolving an inherited
member. It can use the mapper directly for declared members. Of
1,424,847 layouts, 858,781 had no inherited members. This includes
78,982 that had bases but contributed no inherited slots.

| Project | Layouts | No inherited member | One base used | Several bases stored | Appended receiver | Modeled saving, MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 55,790 | 38,404 | 14,615 | 2,771 | 33,847 | 0.43 |
| webpack | 95,374 | 51,194 | 39,653 | 4,527 | 40,540 | 0.73 |
| vscode | 426,898 | 274,553 | 138,879 | 13,466 | 202,419 | 3.21 |
| mikro-orm | 254,763 | 174,244 | 63,947 | 16,572 | 133,276 | 1.88 |
| drizzle-orm | 135,546 | 82,614 | 34,023 | 18,909 | 39,551 | 1.15 |
| supabase-studio | 243,683 | 140,861 | 86,754 | 16,068 | 96,361 | 2.22 |
| mui-docs | 212,793 | 96,911 | 72,467 | 43,415 | 38,508 | 1.59 |
| All | 1,424,847 | 858,781 | 450,338 | 115,728 | 584,502 | 11.19 |

The model replaces a 32-byte record plus a 16-byte descriptor for
nonempty bases with a 24-byte record. It charges another 16 bytes for
the mapper and one base, or 24 bytes for the mapper and a slice when
there are multiple bases to retain. Each multiple-base layout with at
least one inherited slot keeps the entire list. An earlier decision
to allocate the base elements themselves stays unchanged.

The receiver column counts a separate allocation. Resolving a type
reference appended a receiver 584,502 times. Those lists contained
2,004,701 elements including the receiver. A mapper with only one
element can store it directly in 44,973 cases. Building the other lists
in their destination avoids the temporary vector. The table estimates
cumulative record sizes in development runs with default checkers.
All seven results matched the control in fast mode.

## Can the checker build member records with fewer allocations?

A third comparison kept the same schedule. One variant reserved space
for signatures only on member records that needed them. The next built
argument lists with an appended receiver directly in the arena and
passed a lone receiver by value. The last recycled temporary mappers
for generic aliases, defaults and variance markers after checking for
retained references.

| Trial | Serial instructions | Serial elapsed | Serial RSS | Elapsed | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Separate signature storage | +0.02% | +0.50% | −0.12% | −0.37% | +0.04% |
| Append receiver in arena | −0.02% | +0.69% | +0.00% | +0.85% | +0.32% |
| Recycle temporary mappers | <0.01% lower | +0.53% | −0.10% | −0.01% | −0.19% |

Moving the signature storage lowered serial RSS in 22 of 28 pairs
but default RSS in only 10. Appending the receiver in the arena
lowered serial instructions on all seven projects and in 23 of 28
pairs. The default run took longer on six projects. Recycling mappers
changed the median serial instruction count by less than 0.01%.
All 280 invocations matched in output and status by project and mode.

## Can two ID groups share a directory entry?

In a separate instrumented run I counted type-node, value-symbol and
signature stores when each checker finished. Groups hold up to 128
values. A gap in insertion order adds a 128-byte permutation so that
links issued before the gap keep their original slot. The table counts
directory lengths in slots and reserved capacities in bytes. It includes
groups with a permutation among the full groups.

| Project | Directory slots | Allocated groups | Full groups | Directory, MiB | Permutation maps, MiB | Unused value capacity, MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| xstate-main | 38,432 | 8,056 | 3,627 | 0.33 | 0.56 | 0.25 |
| webpack | 242,102 | 28,472 | 9,480 | 2.06 | 2.39 | 1.09 |
| vscode | 1,824,872 | 168,122 | 43,934 | 15.73 | 15.54 | 6.61 |
| mikro-orm | 622,520 | 56,763 | 35,771 | 5.25 | 2.66 | 1.21 |
| drizzle-orm | 176,471 | 20,686 | 12,279 | 1.49 | 1.10 | 0.45 |
| supabase-studio | 593,944 | 80,308 | 30,777 | 5.11 | 6.14 | 2.85 |
| mui-docs | 547,498 | 57,207 | 38,920 | 4.62 | 2.28 | 1.12 |
| All | 4,045,839 | 419,614 | 174,788 | 34.59 | 30.67 | 13.57 |

Workers reserve 256 IDs at once. Putting both 128-ID groups under
one directory entry would save 17.29 MiB if directory capacity halved.
It would cost 32 bytes for each previously absent half, at most 12.81 MiB
over these seven projects. Each half can still allocate its values and
map independently. The actual directory growth depends on the order in
which each worker visits the files.

Of the 251,281 groups with a permutation, 146,870 held eight
or fewer values. Keeping those offsets in eight bytes could avoid
17.93 MiB of permutation maps at the cost of 3.20 MiB in larger
headers, before allocator rounding. A second trace counted 12,723,772
of 281,797,320 accesses in such groups at the time of the access.
This includes groups that grew beyond eight later. Both traces used
default checkers in fast mode and matched the control for each project.
The estimates add up multiple processes and workers at exit. They do
not measure the peak of any single process.

## What to change next

* Separate a stored link from a borrowed view. A four-byte index needs an
  owner at lookup. Amortize that owner across a group and count the directory,
  unused slots, cross-file links and lookup loads. In a VS Code allocation
  trace a new eight-byte directory entry per syntax node would cost 135.5 MiB
  just to save 23.6 MiB in node arrays. The same all-record directory lost
  space for node, type and symbol arrays combined on all five projects.
* Keep common reads direct. A compiler experiment that simplified parent
  access displaced source ranges and flags. It saved no peak memory on the
  median project. Borrowing a symbol owner once per operation reduced
  single-threaded instructions by 0.11% across 22 projects. Default peak
  RSS changed by +0.03% and elapsed time by +0.47%. Both experiments stayed outside the compiler.
* Reduce allocations before workers finish. In instrumented development
  runs on the five projects, 97.46–100% of the bytes requested from the
  two graphs still coexisted at the largest sample. Samples were taken at
  checker initialization, worker retirement and exit. They include batch
  capacity and are distinct from RSS. Retiring checker storage earlier at
  the end of a queue has limited scope to reduce this overlap.
* Recover early release separately for projects that benefit. A scoped
  visit must prevent the file's references from escaping through diagnostics,
  bound symbols or checker caches. Keep stable diagnostic data alive across
  the visit. Do not weaken publication or recover pointers from integer keys.

## Measurement details

The release builds used Rust 1.100.1 on the same 14-core Apple M3 Max,
fat LTO, one code generation unit, full debug information and no stripping.
For each pinned project and overlay, use the environment from
[`cleanEnvironment`](../bench/lib.mjs) with `TSRS_FAST=1` and the flags
`-p <config> --noEmit --incremental false --pretty false`. Serial means
`--singleThreaded`. The safe executable was built before changes to
comments and a compile-time layout assertion at the named revision.

Each compiler warmed up once per project and mode. The four measured orders
were ABDC, BCAD, CDBA and DACB, rotated by project. The historical series
used the same schedule with its four revisions. The owner-borrow experiment
alternated two builds over four pairs. Elapsed time includes launching
macOS `/usr/bin/time -l`, which supplied peak RSS and processor counters.
Compiler output and status matched within each group, including projects
that produced diagnostics. Each number below uses the median of four runs
at the default checker count. Cycles per instruction uses the median of
the per-run ratios.

| A → D | Instructions, billions | Peak RSS, MiB | Elapsed, ms | Cycles per instruction |
| --- | ---: | ---: | ---: | ---: |
| vscode | 79.43 → 78.60 | 1882.2 → 2607.4 | 890.0 → 984.5 | +11.58% |
| xstate-main | 6.73 → 6.63 | 223.3 → 274.4 | 116.6 → 127.2 | +8.98% |
| webpack | 12.45 → 12.44 | 438.8 → 511.8 | 140.1 → 154.0 | +10.67% |
| mui-docs | 73.15 → 69.87 | 1421.6 → 1475.5 | 1021.3 → 1090.6 | +8.35% |
| Compiler | 1.72 → 1.68 | 73.8 → 88.7 | 61.8 → 64.2 | +10.33% |
| Compiler-Unions | 3.08 → 2.92 | 79.0 → 95.4 | 89.2 → 95.3 | +12.73% |
| cal-diy | 58.79 → 56.15 | 1561.8 → 1771.6 | 621.7 → 671.0 | +11.73% |
| formbricks-web | 60.14 → 58.48 | 1714.1 → 1996.8 | 704.9 → 762.9 | +12.07% |
| supabase-studio | 64.72 → 61.03 | 1419.5 → 1693.6 | 774.6 → 828.9 | +13.90% |
| t3code-server | 61.55 → 60.97 | 1413.8 → 1832.0 | 639.6 → 722.6 | +15.52% |
| mikro-orm | 53.66 → 51.83 | 1444.5 → 1688.3 | 557.7 → 617.8 | +16.08% |
| next-packages-next | 18.44 → 18.11 | 580.3 → 667.8 | 235.3 → 264.1 | +12.29% |
| next-root | 18.52 → 18.63 | 438.9 → 548.7 | 382.9 → 405.6 | +2.49% |
| storybook | 13.29 → 13.27 | 422.3 → 491.7 | 168.9 → 182.5 | +8.68% |
| nuxt | 12.68 → 12.47 | 428.0 → 492.4 | 188.6 → 202.0 | +8.57% |
| playwright | 10.66 → 10.42 | 408.8 → 472.0 | 135.4 → 139.6 | +1.31% |
| drizzle-orm | 13.22 → 13.46 | 458.9 → 563.0 | 143.5 → 162.8 | +13.34% |
| typeorm | 7.65 → 7.89 | 227.1 → 273.1 | 170.4 → 230.0 | +30.51% |
| date-fns | 4.73 → 4.65 | 169.3 → 205.3 | 134.5 → 136.5 | +1.52% |
| opencode-core | 73.34 → 72.64 | 1601.6 → 2019.2 | 839.4 → 983.9 | +15.07% |
| lobehub | 376.02 → 368.11 | 5747.9 → 6796.3 | 4047.7 → 4537.7 | +12.43% |
| sentry | 105.25 → 101.40 | 1911.7 → 2442.4 | 1234.3 → 1343.1 | +11.77% |

The six projects selected for timing follow-up ran twelve more times per
configuration. All six still took longer. The TypeORM increase fell from
35.0% to 5.9%, which illustrates the uncertainty of individual short runs.
Substituting those six longer comparisons gave catalog medians of +9.46%
elapsed and +19.81% peak RSS. With `TSRS_FAST` unset on the five projects
in the historical comparison, the separate A → D medians were +11.36%
elapsed and +16.39% peak RSS.
