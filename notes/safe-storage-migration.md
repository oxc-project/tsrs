# Safe storage migration

See the [current results](safe-storage-results.md) for the Rust-owned
allocator, layout changes and remaining cost against the original compiler.
This log includes intermediate designs that have since been replaced.

## Typed string and slice borrows

On 64-bit targets a handle now references the original `&str`, slice
or alternate value in its owner's storage. A shared field publishes
that reference through `AtomicRef`. No reader has to reconstruct a slice
from an address and a length or assume that a byte slice contains UTF-8.
The length and address limits of the old encoding no longer constrain
storage. An optional handle now occupies eight bytes instead of sixteen.

Short inputs previously needed no separate descriptor. Storing one for
every symbol name cost sixteen bytes in the name proxy regression case.
Keeping the name directly in the immutable symbol data saves that
allocation and increases the 64-bit payload from sixteen to twenty-four
bytes. These are layout measurements. They do not predict peak RSS.

## Who owns a long list

The original packed slice stored the address and length in a single
word. A list of 65,536 type handles needed an extra descriptor.
That allocation used to follow an implicit conversion from the checker
to the file graph. In the regression case, setting the outer parameters
of a type node, setting a signature's type parameters and cloning the
link left 48 bytes in the file graph on macOS. These descriptors now
live with their lists and the file graph does not grow.

`997b8986a` fixes the owner for signature, inference, mapper and type
lists. `03152b62b` removes the conversion that hid the mistake.
`ProgramStorage` still provides access to the configuration. A caller
requesting a retained checker passes `&db.checker`. A checker that
needs to create a file record must use `db.config` explicitly.

The case covers absent, empty, singleton, 65,535 and 65,536 entries
across two checker lifetimes. All 44 checker tests passed with compressed
handles, plain pointers and the shared graph. With the explicit owner
selection, the seven affected integration suites passed 735 cases and
skipped four.

## Scratch scopes and permanent storage

A scratch escape can target another region or the calling thread. A
region needs a live owner and a lock. A thread destination needs neither
until a caller uses its arena. Scope guards stay on the calling thread
and prevent it from handing off an existing arena. The scope stack
therefore stores a thread marker or the entered region. It no longer
keeps separate copies of the three arena addresses for routing.

In `routing_scratch_and_diagnostics_does_not_acquire_a_thread_arena`,
the previous implementation took a permanent arena as soon as the
worker entered its first scratch scope. The worker now goes through
two scratch scopes, a diagnostic route and an explicit thread scope
without taking an arena. The first permanent allocation takes one.
`arena_used_bytes` counts used bytes in place and reports zero for
an idle worker, including after handoff.

The core suite passed 258 cases on macOS with compressed handles,
246 with plain pointers, 262 with the shared graph and 260 on Linux
x86-64. The AST, checker, compiler, incremental and module specifier
suites passed another 267 cases. A separate compile check inserted
an unsafe function into each of the arena, pointer and reservation
modules in a temporary copy. Rust rejected all three.

## Ancestor walks and node factory allocation

Two comparisons used `6b373c292` as the borrowed control on the M3 Max.
Four release builds with full symbols and no stripping ran in rotating
order. After a warmup per mode, each build ran twice per project with
one checker for retired instructions and four times with the default
count for peak RSS and elapsed time. The table gives medians across
the ten catalog projects. Parentheses count the projects that decreased.
The 640 runs agreed on output, diagnostics and exit status within each
project and mode.

| Experiment | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| Classify ancestors for conditional types | −0.18% (8) | −0.09% (7) | −1.43% (8) |
| Classify ancestors for identifier flow | −0.18% (8) | +0.07% (4) | +0.68% (3) |
| Share the factory's two counters in one allocation | −0.05% (8) | +0.26% (3) | −0.73% (6) |
| Also reserve eight identifier records at a time | −0.01% (7) | +0.39% (0) | +0.31% (4) |

The conditional walk retired 0.53% more instructions on webpack and
0.45% more on VS Code. Peak RSS on webpack rose 1.46%. The identifier
walk took longer on seven projects. Consolidating the counters used more
instructions on Supabase Studio (+1.35%). Adding identifier batches raised
peak RSS on all ten projects. All four experiments stayed out of the tree.

## Single constructor and index records

A separate experiment extended the single call signature representation
to constructors and index signatures. A second version read each part on
demand. Both used the same measurement procedure as the ancestor walks
above, with a later control that also borrows the watch library cache.
All 320 runs agreed on output, diagnostics and exit status.

| Experiment | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| Specialize single constructors and indexes | −0.07% (8) | −0.22% (7) | −0.18% (5) |
| Also read only the requested part | −0.04% (7) | −0.19% (7) | −0.22% (6) |

The first version raised peak RSS on MikroORM by 1.59%. The second
reduced peak RSS by 2.51% on Drizzle and instructions by 0.66% on VS Code,
but increased peak RSS by 0.92% on MikroORM and 1.54% in the 2,000-edit
language server run. Neither change landed.

## Batching short lists

Another comparison used the watch library control and the same settings.
One build copied type arguments and union and intersection constituents
into batches of adjacent records. A second build extended this to signature
parameters and skipped the worker lookup for empty slices. All 320 checks
agreed on output, diagnostics and exit status.

| Experiment | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| Batch type lists | −0.02% (6) | −0.09% (6) | −1.18% (7) |
| Also batch parameters and skip empty lists | −0.17% (9) | −0.08% (6) | −0.74% (6) |

The first version retired 1.38% more instructions on Supabase Studio.
The second cut peak RSS by 2.56% on Drizzle. It retired 0.55% more
instructions on VS Code and took 4.19% longer on webpack. The small
number of runs does not establish a repeatable timing change. Both
versions remain experiments.

## Checker lifetime in type-aware lint rules

A lint session owns its file graph across rule visits. A rule can keep
types between listeners on a single visit. The built-in registry now
creates those listeners inside `for_each_checker_query`. The checker
lends its private storage to the visit. A report contains owned data,
so returning it keeps no borrow of the checker. The default checker
parameter of `Rule` and `RuleContext` preserves the interface for callers
whose checker lives as long as their program.

The rule suite passed 8,829 cases with 26 upstream skips. A separate
comparison against the previous TSRS driver covered one project,
rules alone, rules with semantic diagnostics and declaration settings.
Both one checker and the default count produced matching reports.

## Returning unused pages to the reservation

The retirement queue takes ownership of a slab's reservation chunk
or borrows a disposal after the last destructor has run. It combines
neighbouring ranges before handing whole pages to the reservation.
The queue is the only module that can construct the page batch. This
puts the unsafe operating system calls in the reservation and lets
the queue forbid unsafe code. The [inventory](unsafe-audit.md) counts
17 remaining core sites. The core integration suite passed 257 cases
on macOS with compression, 245 with plain pointers and 259 on Linux
in an x86-64 VM.

## Tuple flags, link directories and relation tables

These experiments used the borrowed graphs in `6b373c292` as a control.
Four release builds ran in rotating order with full symbols and no
stripping on the M3 Max. After a warmup for each mode, each project
ran twice with one checker for instructions and four times with the
default count for peak RSS and elapsed time. The table gives the median
change across the ten catalog projects, with the number that decreased
in parentheses. Output, diagnostics and exit status agreed in all
960 runs including warmups.

| Experiment | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| Memoize tuple targets | +0.13% (2) | −0.10% (8) | −1.72% (8) |
| Also set the target at reference creation | +0.12% (1) | −0.05% (5) | −0.93% (9) |
| Allocate slot indices at the first gap | +0.07% (4) | −0.22% (8) | −0.99% (7) |
| Also store each directory entry inline | +0.11% (4) | +1.17% (1) | −1.54% (8) |
| Use a hash table entry for relation updates | −0.02% (6) | −0.06% (6) | +0.45% (4) |
| Store relation keys and results in open-addressed slots | +0.09% (2) | −0.15% (8) | +1.25% (2) |

None of these changes landed. The tuple variants retired more
instructions on eight and nine projects respectively. Allocating
indices lazily saved 3.47% peak RSS on Drizzle, but added 1.49%
instructions on Supabase Studio. Inline groups raised peak RSS on
nine projects. Using the entry API increased elapsed time on Supabase
Studio by 3.02%. The open-addressed table added instructions and
elapsed time on eight projects each.

## Keeping semantic records with a build worker

A watch session or project builder can keep file storage across programs.
That used to keep semantic records from completed projects as well.
A direct checker handle can expose a type for the lifetime of that
storage. Reference collection, declaration signatures and transforms
only need a checker while the callback runs. The compiler now gives
these callbacks a separate borrow through `for_each_checker_query`.

With private checker storage, each worker keeps its types across the
passes that use them. Projects that require emit can reuse earlier
checking decisions. Dropping the project releases the remaining private
workers. The shared graph build and external pools keep their own
checkout rules. A watch query that starts with one file creates that
file's worker first. Other workers start on demand, using the original
file assignments. Requested phase diagnostics still initialize the full
pool for consistent reporting.

The regression `build_releases_checker_records_after_declaration_emit`
keeps the compiler storage alive after dropping the program. A weak
reference to a marker on the checker could still be upgraded before
the change. It now expires, the outer checker arena stays at its
initial size and TS2322 still points at the original file. The checker
identity stays the same through checking and both output formats.

The compiler, incremental and project integration runs for the watch
change passed 359 cases. The project build change passed 189 checker,
compiler and incremental cases. A separate compiler run passed 108 cases
with the shared graph feature compiled in. The pinned Go compiler
and TSRS agreed on emitted JavaScript, declarations, both map formats
and build info for two ten-project layouts, sharing one dependency
or forming a chain. The comparison excluded the extra `tsrsVersion`
field. Both a single checker and the default checker count were covered.

## Releasing checker borrows after a transform

A visitor can capture a resolver for one query and return a tree that
belongs to the file graph. `ScopedNodeVisitor<'db, 'v>` expresses those
two borrows separately. JavaScript transforms and declaration visitors
now take a resolver with the checker's lifetime. The existing
`NodeVisitor`, `Transformer`, `TransformOptions` and `Resolver` aliases
use the file lifetime for both borrows.

Only the transform needs the emit host. The printer borrows the program
and works from completed trees. A declaration map keeps a file and line
offsets. This lets a caller give back a checker before printing.
An integration case drops both the visitor and its captured string
before inspecting the replacement identifier.

For a single file, a declaration diagnostic query now borrows the
checker in its pool slot. Previously, such a query could switch a live
worker to program storage and lose the worker's caches. A query after
retirement runs in a temporary checker. Both paths return diagnostics
owned by the file graph. A cache hit needs no checker.

The previous implementation changed the checker ID on the first query
in `declaration_diagnostic_survives_its_private_checker`. The new one
keeps that ID, uses no program checker records, and returns the same
diagnostics on a canceled cache hit. The test reads TS4094 and its
source after dropping the program. The compiler, incremental and checker
suites passed 358 cases. The pinned Go compiler reported TS4094 at the
same position. A separate comparison covered 718 variants with no
differences in the available baselines for errors, types, symbols,
JavaScript, maps or source map traces.

### Checker directory experiments

The first two variants replaced boxed groups of 128 IDs with a
directory of 32-bit indices into a vector of groups. Sequential IDs
could use their offset directly. One variant built the slot index on
the first gap. The other kept up to eight keys inline before allocating
the index. Both reduced memory on most projects. The extra lookups cost
instructions on nine and ten projects respectively.

The other variants packed small inline records into pages of 63 groups
of 32. The directory covered either 1,024 or 512 IDs per block.
Neither produced a consistent memory saving. All four were discarded.

The table shows percentage changes in single-checker instructions,
default peak RSS and default elapsed time, in that order, against
`bc42a3357`. Each pair ran interleaved with that baseline and
`9cb24ea7c20d` on the M3 Max using unstripped releases with full
debug symbols. Each mode had one warmup followed by two single-checker
or four default runs. Output and exit status matched in all 640 runs.

| Project | Index on gap | Eight keys | 1,024 IDs | 512 IDs |
| --- | ---: | ---: | ---: | ---: |
| vscode | +1.16% / −0.49% / +0.03% | +2.45% / −0.71% / +1.74% | −0.22% / +0.04% / +0.53% | −0.20% / −0.16% / −1.04% |
| xstate-main | +1.90% / −0.04% / −0.35% | +2.53% / −0.01% / +0.17% | +1.95% / −0.13% / +0.26% | +0.25% / −0.12% / +0.25% |
| webpack | +0.45% / −0.48% / −0.12% | +1.99% / −1.01% / −0.37% | +0.45% / +0.21% / −2.59% | +0.42% / +1.16% / −1.56% |
| Compiler | +0.21% / +0.09% / +5.68% | +1.65% / −0.33% / +4.64% | +0.67% / −0.01% / +0.81% | +0.68% / −0.14% / −0.90% |
| Compiler-Unions | −0.00% / −0.32% / −1.73% | +0.24% / −0.26% / −0.93% | +0.59% / +0.51% / −0.86% | +0.41% / +0.19% / −1.08% |
| supabase-studio | +3.21% / −0.51% / −1.00% | +3.52% / −0.76% / +2.58% | +0.22% / +0.01% / +1.72% | +1.64% / +0.40% / −1.26% |
| mikro-orm | +0.47% / −0.42% / −4.94% | +1.13% / −2.37% / −2.76% | +0.14% / −0.05% / −2.38% | +0.56% / +0.74% / +0.07% |
| drizzle-orm | +0.60% / −2.39% / +0.38% | +1.22% / −0.83% / +4.03% | +1.67% / −0.10% / −1.31% | +0.07% / −0.20% / +0.02% |
| date-fns | +0.24% / −0.70% / +1.88% | +0.52% / −1.24% / +3.30% | +0.03% / −0.48% / −3.38% | −0.16% / −0.45% / +0.16% |
| sentry | +0.32% / −0.78% / −1.57% | +0.61% / −0.94% / −2.30% | −0.80% / +0.50% / +0.24% | −1.55% / +0.11% / +1.51% |
| **Median** | +0.46% / −0.49% / −0.24% | +1.43% / −0.79% / +0.95% | +0.33% / +0.00% / −0.31% | +0.33% / −0.01% / −0.44% |

## Restoring Linux page advice on the command graph

The one-shot CLI used to request transparent huge pages for large
thread-arena chunks. Moving file and checker allocations to borrowed
graphs sent even process-lifetime chunks to the regular slab allocator.
In an x86-64 Linux 6.18.52 VM, the new integration case reproduced the
missing `hg` flag in `/proc/self/smaps` on the old allocation path.

With compressed pointers, the default graph marked `process_lifetime`
now requests the existing aligned allocation for chunks of at least
2 MiB. The graph owns the chunk and counts the entire rounded capacity.
Its workers can use that extra capacity. Small chunks and replaceable
graphs keep their previous policy. The kernel decides whether to back a
mapping with huge pages. Where it does, the last partially used page of
each worker may cost up to 2 MiB of resident memory.

The test verified page advice, alignment, capacity and contents against
an ordinary graph. All 259 Linux core integration cases passed, as did
257 compressed and 245 plain-pointer cases on macOS. The VM verifies
mapping policy only. Native Linux timing, instructions and peak RSS
remain unmeasured for this change. [Previous Linux measurements](linux-x86-round.md)
describe why the one-shot allocator requested this advice.

## Giving cached diagnostics a single owner

File storage already owns diagnostics, their chains and related
information. The declaration cache and the project checker pool can
keep these handles for the life of that graph. Neither cache needs
to traverse a diagnostic to retain the caller's allocation region.
This removes the public `tsrs_ast::note_diagnostic_escape` helper.
Clients keep the graph alive through the borrow on the diagnostic.
The configuration registry likewise allocates through the session's
configuration graph and no longer changes the thread's active arena.

The merged-diagnostic integration case releases the checker region
before reading both related messages. It also checks that all three
records live in the file graph. The AST, compiler and project suites
passed 385 cases together.

### Comparison

I isolated both changes on `bc42a3357`. The other builds were the
original `9cb24ea7c20d` and a version with only the diagnostic change.
The M3 Max ran unstripped releases with full debug symbols, one warmup
per mode, two single-checker rounds for instructions and four default
rounds for peak RSS and time. All 320 outputs and exit codes matched.

The table compares the borrowed build with both changes. The medians
changed by −0.06% instructions, −0.06% peak RSS and −0.27% time.
Results varied across projects. These differences are too small to
infer a speedup. Against the original compiler the medians were
+1.99%, −2.16% and +3.81%. VS Code still used 8.69% more memory.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.31 → 71.76 (−0.76%) | 2039.6 → 2039.6 (+0.00%) | 935.6 → 935.7 (+0.02%) |
| xstate-main | 5.46 → 5.47 (+0.05%) | 215.7 → 216.5 (+0.39%) | 120.9 → 123.0 (+1.71%) |
| webpack | 9.38 → 9.39 (+0.10%) | 401.8 → 400.7 (−0.27%) | 150.8 → 146.3 (−2.97%) |
| Compiler | 1.50 → 1.50 (+0.09%) | 72.7 → 72.8 (+0.10%) | 61.3 → 61.9 (+1.06%) |
| Compiler-Unions | 2.51 → 2.51 (+0.03%) | 77.3 → 77.7 (+0.57%) | 89.3 → 90.3 (+1.09%) |
| supabase-studio | 38.27 → 38.25 (−0.07%) | 1348.3 → 1346.7 (−0.12%) | 788.1 → 795.2 (+0.90%) |
| mikro-orm | 38.16 → 37.99 (−0.45%) | 1383.1 → 1385.9 (+0.20%) | 608.5 → 600.6 (−1.30%) |
| drizzle-orm | 5.44 → 5.44 (−0.06%) | 458.9 → 456.4 (−0.54%) | 165.5 → 160.4 (−3.10%) |
| date-fns | 4.23 → 4.22 (−0.13%) | 168.2 → 167.7 (−0.31%) | 132.3 → 130.1 (−1.71%) |
| sentry | 74.90 → 74.83 (−0.09%) | 1932.9 → 1927.3 (−0.29%) | 1287.2 → 1280.2 (−0.55%) |

The same comparison on longer sessions shows mixed timing changes.

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.608 → 1.607 (−0.06%) | 17.72 → 17.63 (−0.53%) | 151.9 → 148.8 (−2.02%) |
| 80 × 600 | 1.595 → 1.595 (−0.01%) | 19.84 → 19.77 (−0.39%) | 114.8 → 115.4 (+0.48%) |
| 60 × 1,200 | 2.279 → 2.279 (−0.02%) | 23.36 → 23.28 (−0.33%) | 151.7 → 153.2 (+1.05%) |
| 120 × 250 with library | 2.755 → 2.740 (−0.54%) | 77.19 → 77.22 (+0.04%) | 203.4 → 200.7 (−1.32%) |
| 2,500 × 100 | 11.087 → 11.116 (+0.26%) | 17.63 → 17.55 (−0.44%) | 1097.1 → 1108.3 (+1.02%) |

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.811 → 1.810 (−0.07%) | 43.20 → 43.19 (−0.04%) | 204.5 → 206.5 (+0.96%) |
| 400, large | 3.327 → 3.328 (+0.03%) | 47.89 → 48.33 (+0.91%) | 274.4 → 258.6 (−5.73%) |
| 2,000, large | 15.880 → 15.863 (−0.11%) | 50.59 → 50.59 (+0.00%) | 1208.1 → 1205.9 (−0.18%) |

The three compiler modes ran 15,854 variants each. The standard and
forced lazy declaration runs kept three known differences each. Fast
mode kept five. FourSlash passed 4,243 with 408 skipped. The ten Rust
suites passed 1,088 with four ignored. The poisoned regression run
passed 262.

## Keeping a single watch builder on its calling thread

A one-project build watch used to start fresh builder threads on every
save. It now runs the task on the watch thread. The same worker can
reuse its allocation chunks, and the reporting path still sees a
completed task. Larger solutions still use the dependency scheduler,
even when a save only affects one task. Project reference
cycles still prevent a build.

### Measurements

The [library merge comparison](#reusing-the-library-merge-in-watch-mode)
describes the M3 Max, unstripped release profile, edit sequence, warmups
and rotation. The builds in this comparison both include an experiment
with session worker startup. Neither watch command uses those workers.
Here are the medians for three sessions of 64 saves per mode, first
against the borrowed build with the library merge.

| Command | Instructions, billions | Peak RSS, MiB | Elapsed, ms | CPU time, ms | Median save, ms | p95 save, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| build watch, no emit | 4.888 → 4.604 (−5.81%) | 58.42 → 48.86 (−16.37%) | 7414 → 7295 (−1.61%) | 1710 → 1480 (−13.45%) | 109.0 → 107.4 (−1.48%) | 116.7 → 115.6 (−0.88%) |
| build watch, emit | 10.056 → 9.750 (−3.04%) | 68.50 → 50.28 (−26.60%) | 7790 → 7744 (−0.59%) | 2060 → 1880 (−8.74%) | 114.9 → 112.8 (−1.86%) | 125.1 → 123.8 (−1.05%) |

The comparison with `9cb24ea7c20d` shows how much work remains.
Both modes still retire more instructions.

| Command | Instructions, billions | Peak RSS, MiB | Elapsed, ms | CPU time, ms | Median save, ms | p95 save, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| build watch, no emit | 4.467 → 4.604 (+3.08%) | 58.53 → 48.86 (−16.52%) | 7212 → 7295 (+1.15%) | 1400 → 1480 (+5.71%) | 107.1 → 107.4 (+0.27%) | 113.5 → 115.6 (+1.84%) |
| build watch, emit | 9.434 → 9.750 (+3.35%) | 67.95 → 50.28 (−26.01%) | 7745 → 7744 (−0.01%) | 1790 → 1880 (+5.03%) | 114.2 → 112.8 (−1.28%) | 121.0 → 123.8 (+2.27%) |

I left out a separate change to force a mimalloc collection on the
watch thread after dropping a graph. It raised ordinary watch peak
memory with and without emit.

The ten-project CLI comparison used one warmup per mode, two measured
single-checker rounds and four default-checker rounds. All 320 outputs
and statuses matched. The scheduler only changes build watch. The
median CLI changes were +0.03% instructions, +0.13% peak RSS and
−0.32% elapsed time against the borrowed build. Against the original
compiler they were +1.96%, −2.48% and +6.57%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.78 → 71.79 (+0.01%) | 2040.9 → 2044.2 (+0.16%) | 897.3 → 901.2 (+0.43%) |
| xstate-main | 5.47 → 5.46 (−0.10%) | 217.0 → 217.0 (−0.02%) | 121.6 → 120.9 (−0.58%) |
| webpack | 9.37 → 9.38 (+0.11%) | 401.3 → 400.6 (−0.15%) | 161.3 → 151.6 (−6.01%) |
| Compiler | 1.50 → 1.50 (+0.15%) | 72.7 → 72.8 (+0.10%) | 62.7 → 62.4 (−0.53%) |
| Compiler-Unions | 2.51 → 2.51 (+0.01%) | 78.1 → 77.7 (−0.43%) | 91.0 → 91.2 (+0.23%) |
| supabase-studio | 38.29 → 38.30 (+0.04%) | 1350.1 → 1350.0 (−0.01%) | 801.6 → 800.7 (−0.11%) |
| mikro-orm | 37.98 → 38.15 (+0.44%) | 1363.2 → 1373.1 (+0.73%) | 620.0 → 604.3 (−2.54%) |
| drizzle-orm | 5.45 → 5.45 (+0.02%) | 444.6 → 454.0 (+2.11%) | 156.1 → 158.9 (+1.79%) |
| date-fns | 4.23 → 4.23 (+0.15%) | 167.2 → 167.5 (+0.18%) | 133.5 → 131.8 (−1.20%) |
| sentry | 75.45 → 75.35 (−0.13%) | 1927.0 → 1932.5 (+0.29%) | 1162.7 → 1196.7 (+2.92%) |

All three compiler modes ran 15,854 variants. Checks and forced lazy
declarations kept three known differences each and fast mode kept
five. FourSlash passed 4,243 with 408 skipped. The selected Rust
suites passed 1,089 with four ignored and the poisoned regression
suite passed 262. The combined tree passed 22 native watch tests.
In both build watch modes, all 19 input versions produced the same
diagnostic codes, locations and text as the pinned Go compiler, with
library checking enabled. Go also printed a duplicate empty report
at startup. The comparison used the final report for each input.

## Reusing the library merge in watch mode

A watch graph now owns one library merge for its scoped and retained
checkers. A hit requires the same ordered list of bound files. User
scripts, global augmentations, UMD exports and pattern ambient modules
still get a fresh merge. Each checker gets its own links and types.
Replacing the graph drops the bindings with it. The immutable declaration
probe results remain in the watch session.

### Watch comparison

I isolated this change on `bc42a3357` and compared both builds with
the original compiler at `9cb24ea7c20d`. The M3 Max ran each release
with full debug information and no stripping, with fast mode disabled.
A save in a two-file project changed one initializer among 710 functions,
alternating between a clean build and TS2322. Each mode had six warmup
edits per build followed by three rotated sessions of 64 edits each.
Elapsed time includes the file notification delay.

The first table starts from the borrowed build. Instructions and
peak RSS fell in all four modes.

| Command | Instructions, billions | Peak RSS, MiB | Elapsed, ms | CPU time, ms | Median save, ms | p95 save, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| watch, no emit | 7.600 → 6.934 (−8.76%) | 51.70 → 50.84 (−1.66%) | 7409 → 7402 (−0.10%) | 1740 → 1570 (−9.77%) | 110.6 → 109.4 (−1.10%) | 119.1 → 120.7 (+1.30%) |
| build watch, no emit | 5.312 → 4.930 (−7.18%) | 65.14 → 57.66 (−11.49%) | 7389 → 7347 (−0.57%) | 1730 → 1700 (−1.73%) | 108.7 → 108.5 (−0.16%) | 116.3 → 116.5 (+0.14%) |
| watch, emit | 11.947 → 11.590 (−2.99%) | 55.56 → 54.17 (−2.50%) | 7818 → 7716 (−1.31%) | 2080 → 1910 (−8.17%) | 116.0 → 115.2 (−0.67%) | 125.1 → 124.4 (−0.63%) |
| build watch, emit | 10.420 → 10.086 (−3.20%) | 72.83 → 69.22 (−4.96%) | 7748 → 7752 (+0.06%) | 2140 → 2080 (−2.80%) | 115.6 → 114.9 (−0.65%) | 123.7 → 123.8 (+0.12%) |

Against the original, both ordinary watch modes use substantially
less memory. Build watch with emit still uses 4.48% more, and all
four modes still retire more instructions.

| Command | Instructions, billions | Peak RSS, MiB | Elapsed, ms | CPU time, ms | Median save, ms | p95 save, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| watch, no emit | 6.276 → 6.934 (+10.49%) | 80.61 → 50.84 (−36.93%) | 7376 → 7402 (+0.35%) | 1310 → 1570 (+19.85%) | 108.8 → 109.4 (+0.55%) | 116.5 → 120.7 (+3.54%) |
| build watch, no emit | 4.454 → 4.930 (+10.70%) | 58.39 → 57.66 (−1.26%) | 7241 → 7347 (+1.46%) | 1400 → 1700 (+21.43%) | 107.5 → 108.5 (+0.95%) | 113.3 → 116.5 (+2.83%) |
| watch, emit | 10.934 → 11.590 (+6.00%) | 87.81 → 54.17 (−38.31%) | 7780 → 7716 (−0.83%) | 1720 → 1910 (+11.05%) | 114.8 → 115.2 (+0.35%) | 122.9 → 124.4 (+1.17%) |
| build watch, emit | 9.401 → 10.086 (+7.29%) | 66.25 → 69.22 (+4.48%) | 7671 → 7752 (+1.06%) | 1800 → 2080 (+15.56%) | 114.6 → 114.9 (+0.23%) | 120.5 → 123.8 (+2.73%) |

### Other workloads

The public catalog uses `TSRS_FAST=1` and the same release settings.
This is a control for the non-watch paths. I ran the original, the
borrowed build, the change in isolation and a build that also changed
session worker startup. One warmup per mode preceded two single-checker
runs for instructions and four default-checker runs for peak RSS and
time, with the order rotated. Output and exit status agreed on 320 runs.

Relative to the borrowed build, the median changes were +0.01%
instructions, +0.05% peak RSS and −0.07% time. Against the original
compiler they were +1.97%, −2.10% and +6.45%. The VS Code workload still
used 8.63% more peak memory than the original.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.81 → 71.79 (−0.02%) | 2042.9 → 2043.6 (+0.03%) | 906.3 → 910.7 (+0.49%) |
| xstate-main | 5.47 → 5.46 (−0.03%) | 217.1 → 217.2 (+0.07%) | 121.2 → 122.1 (+0.71%) |
| webpack | 9.37 → 9.38 (+0.11%) | 401.8 → 403.4 (+0.41%) | 146.0 → 149.0 (+2.07%) |
| Compiler | 1.50 → 1.50 (+0.03%) | 72.7 → 72.6 (−0.09%) | 64.3 → 63.4 (−1.33%) |
| Compiler-Unions | 2.51 → 2.51 (+0.10%) | 77.6 → 78.0 (+0.47%) | 90.6 → 94.6 (+4.33%) |
| supabase-studio | 38.26 → 38.28 (+0.05%) | 1348.0 → 1346.6 (−0.10%) | 799.0 → 780.9 (−2.27%) |
| mikro-orm | 38.14 → 37.98 (−0.43%) | 1378.7 → 1388.9 (+0.74%) | 610.9 → 620.5 (+1.57%) |
| drizzle-orm | 5.45 → 5.44 (−0.07%) | 450.7 → 442.7 (−1.76%) | 158.2 → 154.6 (−2.32%) |
| date-fns | 4.23 → 4.23 (+0.03%) | 167.6 → 168.1 (+0.27%) | 133.8 → 133.0 (−0.63%) |
| sentry | 75.43 → 74.86 (−0.75%) | 1930.9 → 1924.2 (−0.35%) | 1188.4 → 1170.7 (−1.49%) |

The editor and snapshot API used the edit workloads and repetition
counts from the watch graph comparison.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.811 → 1.812 (+0.05%) | 43.14 → 43.34 (+0.47%) | 211.4 → 205.3 (−2.85%) |
| 400, large | 3.324 → 3.329 (+0.14%) | 48.27 → 47.86 (−0.84%) | 263.1 → 260.3 (−1.04%) |
| 2,000, large | 15.892 → 15.874 (−0.11%) | 50.51 → 50.45 (−0.11%) | 1218.4 → 1217.8 (−0.05%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.607 → 1.608 (+0.06%) | 17.72 → 17.70 (−0.09%) | 149.0 → 151.9 (+1.97%) |
| 80 × 600 | 1.598 → 1.594 (−0.22%) | 19.86 → 19.81 (−0.24%) | 115.5 → 116.3 (+0.74%) |
| 60 × 1,200 | 2.279 → 2.279 (−0.00%) | 23.36 → 23.34 (−0.07%) | 152.9 → 150.6 (−1.49%) |
| 120 × 250 with library | 2.753 → 2.749 (−0.14%) | 77.06 → 77.03 (−0.04%) | 208.7 → 203.1 (−2.71%) |
| 2,500 × 100 | 11.135 → 11.129 (−0.06%) | 17.63 → 17.62 (−0.04%) | 1073.0 → 1097.1 (+2.25%) |

The compiler and conformance runs covered 15,854 variants per mode.
The same three known differences remained for checks and forced lazy
declarations and five for fast mode. FourSlash passed 4,243 with 408
skipped. The Rust selection passed 1,088 with four ignored and the
poisoned regression run passed 262. All 22 native macOS watch cases
passed on the combined tree. The pinned Go compiler and both Rust builds
reported identical diagnostic lines for 76 builds with changing global
declarations across all four watch commands. The compiler integration case checks
that the checker ID changes while the `globalThis` symbol stays the
same. It failed the symbol comparison before this change.

## Checker-local symbol and file links

A checker fork copies its link tables. Twelve fields storing handles
to types or symbols now use `Cell` in those tables. The old shared
slots were needed for records reachable from several workers. Those
shared records keep their synchronization. A checker can still move
between workers, but the affected symbol link structs can no longer
be shared by reference across threads. Their fields are crate private.

### Comparison

I measured this change in isolation on `6b373c292`, with the original
`9cb24ea7c20d` and a fourth build that also avoided a second lookup of
a resolved type. Each release had full debug symbols and no stripping.
The M3 Max ran one warmup per mode, two single-checker runs for
instructions and four default-checker runs for memory and time in
rotation. All 320 outputs and exit codes matched.

Compared with the borrowed build, the median differences were +0.00%
instructions, −0.06% peak RSS and −0.74% time. The purpose of the
change is to make ownership explicit. The measurements show no clear
speedup. Avoiding the second lookup changed those medians by another
−0.04%, +0.17% and +0.95%, so I kept the lookup. Against the original
compiler the medians for local links were +2.50%, −2.05% and +5.24%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.19 → 72.70 (+0.71%) | 2056.9 → 2054.4 (−0.12%) | 1005.9 → 1009.3 (+0.34%) |
| xstate-main | 5.48 → 5.48 (+0.06%) | 217.2 → 216.8 (−0.16%) | 121.8 → 122.9 (+0.85%) |
| webpack | 9.43 → 9.43 (−0.07%) | 400.4 → 402.8 (+0.61%) | 151.9 → 145.8 (−3.96%) |
| Compiler | 1.51 → 1.51 (−0.10%) | 73.2 → 73.0 (−0.27%) | 61.7 → 59.8 (−3.15%) |
| Compiler-Unions | 2.52 → 2.52 (+0.04%) | 78.2 → 78.3 (+0.16%) | 92.2 → 96.1 (+4.14%) |
| supabase-studio | 38.37 → 38.41 (+0.10%) | 1354.2 → 1354.2 (+0.00%) | 813.5 → 776.0 (−4.60%) |
| mikro-orm | 38.07 → 38.08 (+0.01%) | 1372.9 → 1379.2 (+0.46%) | 624.4 → 619.4 (−0.81%) |
| drizzle-orm | 5.47 → 5.47 (−0.01%) | 445.6 → 446.3 (+0.16%) | 158.3 → 155.7 (−1.64%) |
| date-fns | 4.24 → 4.24 (−0.05%) | 168.9 → 167.9 (−0.59%) | 129.8 → 130.7 (+0.69%) |
| sentry | 76.30 → 75.13 (−1.54%) | 1942.5 → 1929.0 (−0.70%) | 1179.0 → 1171.2 (−0.66%) |

The language server and API produced matching results. The language
server took longer in all three samples. Four of five API workloads
used fewer instructions, less memory and less time.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.769 → 1.763 (−0.35%) | 47.25 → 47.23 (−0.03%) | 214.2 → 217.4 (+1.51%) |
| 400, large | 2.745 → 2.745 (−0.01%) | 67.33 → 67.36 (+0.05%) | 216.4 → 217.6 (+0.57%) |
| 2,000, large | 13.023 → 13.021 (−0.01%) | 71.80 → 71.60 (−0.27%) | 985.7 → 1020.9 (+3.57%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.604 → 1.603 (−0.08%) | 17.80 → 17.73 (−0.35%) | 148.4 → 147.0 (−0.94%) |
| 80 × 600 | 1.597 → 1.596 (−0.03%) | 20.05 → 19.98 (−0.31%) | 114.8 → 113.1 (−1.53%) |
| 60 × 1,200 | 2.284 → 2.283 (−0.03%) | 23.78 → 23.72 (−0.26%) | 149.5 → 148.4 (−0.78%) |
| 120 × 250 with library | 2.742 → 2.745 (+0.09%) | 80.00 → 80.17 (+0.21%) | 201.0 → 209.4 (+4.17%) |
| 2,500 × 100 | 11.070 → 11.057 (−0.11%) | 17.69 → 17.64 (−0.27%) | 1068.1 → 1025.2 (−4.01%) |

Each compiler mode covered 15,854 variants. The same three known
differences remained for checks and forced lazy declarations, and
five for fast mode. The poisoned regression run passed 262 cases.
FourSlash passed 4,243 with 408 skipped. The Rust selection passed
1,083 with four ignored. On the combined tree, all 43 checker
integration cases passed.

## Retiring the old thread arena handoff

The earlier [thread arena experiment](mem-round4.md) shared partially
filled chunks among successive parser and checker workers. File and
checker records now borrow separate graphs. On VS Code the memory
report for the borrowed build showed no thread arenas after parsing
or checking. The file graph held 830.5 and 954.2 MiB resident at
those points. Broadcasting to all the parser workers, returning a
thread arena when a checker finished and discarding its unused Linux
huge page tail no longer help these allocations. Removing the unused
`trim_own_arena_tail` function removes one unsafe block. The source
inventory now has 20 allocator and pointer sites and 60 system or FFI
sites. The explicit thread arena handoff is still available.

Checked leaves used to release individual file regions. A borrowed
tree can have live handles in other records until the file graph drops.
Retiring the registration alone no longer justifies predicting leaf
files and computing incoming references on every eligible command.
A memory target still enables tracking up to 16 checkers to preserve
the order used for checker recycling. Explicit `TSRS_FREE_LEAVES`
options still work. These defaults also apply to the lint CLI.

### Comparison

I isolated both changes on the same borrowed build at `6b373c292`.
This predates the later watch changes. The other three builds were
the original `9cb24ea7c20d`, the borrowed build with just the worker
cleanup and the borrowed build with both changes. Each release had
debug symbols and no stripping. The M3 Max ran one warmup per mode,
two single-checker measurements and four default-checker measurements
in rotation. All 320 outputs and exit statuses matched.

The table compares the borrowed build with both changes. The median
changes were −0.10% instructions, −0.12% peak RSS and −0.69% time.
The worker cleanup alone changed the medians by +0.02%, −0.11% and
+0.35%. Dropping default leaf tracking then reduced instructions on
eight projects with a median change of −0.08%. These small changes
and mixed timing results do not establish a speedup. Against the
original compiler, the medians were +2.03%, −1.13% and +6.79%.
VS Code still used 9.13% more memory.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.78 → 72.68 (−0.14%) | 2056.4 → 2053.6 (−0.14%) | 942.8 → 933.9 (−0.95%) |
| xstate-main | 5.48 → 5.47 (−0.22%) | 218.1 → 216.9 (−0.53%) | 122.2 → 129.1 (+5.64%) |
| webpack | 9.44 → 9.43 (−0.06%) | 403.0 → 401.1 (−0.46%) | 148.8 → 148.1 (−0.43%) |
| Compiler | 1.51 → 1.51 (+0.20%) | 73.1 → 73.0 (−0.17%) | 62.1 → 65.7 (+5.72%) |
| Compiler-Unions | 2.52 → 2.53 (+0.05%) | 77.8 → 78.1 (+0.36%) | 115.5 → 93.7 (−18.91%) |
| supabase-studio | 38.41 → 38.33 (−0.21%) | 1356.5 → 1355.2 (−0.10%) | 793.8 → 813.0 (+2.43%) |
| mikro-orm | 38.09 → 38.25 (+0.41%) | 1369.2 → 1409.4 (+2.94%) | 637.5 → 638.0 (+0.09%) |
| drizzle-orm | 5.46 → 5.47 (+0.11%) | 452.2 → 460.1 (+1.73%) | 160.7 → 157.3 (−2.12%) |
| date-fns | 4.24 → 4.23 (−0.30%) | 168.4 → 168.2 (−0.11%) | 132.6 → 128.4 (−3.15%) |
| sentry | 75.14 → 74.93 (−0.28%) | 1940.3 → 1930.4 (−0.51%) | 1192.3 → 1177.4 (−1.25%) |

The language server and API also matched their edit workload results.
Neither command uses the CLI leaf policy.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.767 → 1.767 (+0.01%) | 47.23 → 47.20 (−0.07%) | 192.6 → 193.9 (+0.72%) |
| 400, large | 2.748 → 2.749 (+0.03%) | 67.80 → 67.50 (−0.44%) | 218.2 → 220.1 (+0.90%) |
| 2,000, large | 13.056 → 13.060 (+0.03%) | 71.51 → 71.12 (−0.55%) | 1020.8 → 1013.4 (−0.72%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.602 → 1.602 (−0.03%) | 17.80 → 17.83 (+0.18%) | 147.1 → 149.2 (+1.44%) |
| 80 × 600 | 1.598 → 1.596 (−0.09%) | 20.07 → 20.09 (+0.12%) | 119.5 → 115.8 (−3.13%) |
| 60 × 1,200 | 2.283 → 2.284 (+0.03%) | 23.78 → 23.80 (+0.07%) | 151.2 → 149.6 (−1.02%) |
| 120 × 250 with library | 2.734 → 2.747 (+0.48%) | 80.03 → 80.55 (+0.64%) | 201.4 → 203.8 (+1.20%) |
| 2,500 × 100 | 11.070 → 11.061 (−0.08%) | 17.69 → 17.73 (+0.22%) | 1064.7 → 1079.9 (+1.42%) |

All three compiler runs covered 15,854 variants each. The counts of
known differences were three with checks, three with forced lazy
declarations and five in fast mode. The poisoned regression run passed
262 cases. FourSlash passed 4,243 with 408 skipped. The Rust selection
passed 1,083 cases with four ignored, plus five CLI cases for leaves
and recycling. The current tree also passed six program-region
cases including the two isolated leaf policy checks, the same five
CLI cases and two lint cases involving shared leaf files.

## Retiring watch storage between builds

With borrowed file records, dropping a program no longer releases all of
its syntax. Repeated edits kept growing the file graph. Both watch commands
now give the next build a new owner after graph capacity has grown by half
its initial size, with an allowance between 8 and 512 MiB. A single build
can exceed that budget. Workers count chunk acquisitions. Ordinary record
allocations do not update a shared counter.

A scoped callback prevents old graph handles from reaching the next build.
The command stops its signature job, saves file identities, pending work,
signatures and diagnostics by path, then joins the workers. The existing
watch backend queues edits during this transition. Build watch preserves
unchanged task status and rendered CLI errors. The versioned integration
tests require at least two replacements. One checks that an unrelated
project's error still appears without another build and disappears once
the error is fixed.

The pinned Go compiler and the versioned Rust build processed 36 edits
across three referenced projects. I waited for each edit's emitted content
before comparing diagnostics and files. An earlier driver could mistake
a delayed event from the previous save for the current result. With
1,080 ms after each result the 49 reports and order of all 57 builds
agreed. With 310 ms one run had 45 reports from Go and 49 from Rust.
Both runs matched on final error locations and codes, JavaScript and
declarations after every edit. The compilers also agreed on 24 edits
each with direct options and with a response file, including invalid
configurations followed by recovery.

The measurements used release builds on an M3 Max, with debug symbols
and stripping disabled. In a two-file project each save changed one
initializer in a file with 710 functions. It alternated between
a clean check and TS2322. Each command ran a six-save warmup, followed by three rotated
64-save sessions per build. Elapsed time includes file notifications and
the watch delay. Instructions and peak RSS cover the whole process.


Against `8acfd6bdb`, before the watch changes, peak RSS fell 49–68%.
Instructions rose 8–14%. The intermediate implementation that only
replaced the graph took another 3–6% more instructions than the final
one. Separating the worker chunks, the last change in this comparison,
saved 17–23% peak RSS compared with reusing library probes alone.

| Command | Instructions, billions | Peak RSS, MiB | Elapsed, ms | CPU time, ms | Median save, ms | p95 save, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| watch, no emit | 6.619 → 7.525 (+13.68%) | 162.13 → 52.92 (−67.36%) | 7419 → 7516 (+1.31%) | 1500 → 1770 (+18.00%) | 110.3 → 111.2 (+0.89%) | 115.9 → 118.6 (+2.33%) |
| build watch, no emit | 4.809 → 5.290 (+10.00%) | 127.48 → 65.36 (−48.73%) | 7313 → 8315 (+13.71%) | 1670 → 1800 (+7.78%) | 108.6 → 108.5 (−0.07%) | 115.0 → 117.2 (+1.96%) |
| watch, emit | 11.010 → 11.931 (+8.37%) | 178.16 → 56.50 (−68.29%) | 7747 → 7801 (+0.69%) | 1800 → 2110 (+17.22%) | 115.1 → 115.7 (+0.51%) | 122.8 → 125.7 (+2.34%) |
| build watch, emit | 9.693 → 10.443 (+7.73%) | 167.22 → 73.75 (−55.90%) | 7688 → 7747 (+0.76%) | 1900 → 2120 (+11.58%) | 114.4 → 115.1 (+0.64%) | 121.7 → 123.2 (+1.26%) |

Against the original compiler, both ordinary watch runs used less
memory. Build watch still took 10–11% more peak RSS. Every mode used
more instructions. Median save time increased by 0.7–2.0 ms.

| Command | Instructions, billions | Peak RSS, MiB | Elapsed, ms | CPU time, ms | Median save, ms | p95 save, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| watch, no emit | 6.268 → 7.525 (+20.06%) | 81.14 → 52.92 (−34.78%) | 7433 → 7516 (+1.11%) | 1370 → 1770 (+29.20%) | 110.3 → 111.2 (+0.82%) | 116.3 → 118.6 (+1.97%) |
| build watch, no emit | 4.462 → 5.290 (+18.56%) | 58.77 → 65.36 (+11.22%) | 7261 → 8315 (+14.52%) | 1400 → 1800 (+28.57%) | 107.7 → 108.5 (+0.81%) | 113.8 → 117.2 (+2.95%) |
| watch, emit | 10.932 → 11.931 (+9.15%) | 87.66 → 56.50 (−35.54%) | 7754 → 7801 (+0.60%) | 1730 → 2110 (+21.97%) | 115.0 → 115.7 (+0.57%) | 122.3 → 125.7 (+2.78%) |
| build watch, emit | 9.442 → 10.443 (+10.60%) | 66.84 → 73.75 (+10.33%) | 7705 → 7747 (+0.54%) | 1820 → 2120 (+16.48%) | 113.1 → 115.1 (+1.77%) | 120.4 → 123.2 (+2.31%) |

A few launches took an extra second before the first report, including
two of the three build-watch runs without emit on the new build.
The same delay occurred on the original with emit. I kept these runs
in the figures above. Here are the separate medians for time to first
result and the remainder of the process, in milliseconds.

| Mode | Original | Before watch changes | First replacement implementation | With library replay | Separate chunks |
| --- | ---: | ---: | ---: | ---: | ---: |
| watch, no emit | 59 / 7384 | 60 / 7362 | 60 / 7440 | 57 / 7467 | 57 / 7451 |
| build watch, no emit | 60 / 7210 | 54 / 7259 | 1067 / 7349 | 57 / 7364 | 1059 / 7286 |
| watch, emit | 67 / 7662 | 63 / 7683 | 52 / 7778 | 66 / 7734 | 63 / 7737 |
| build watch, emit | 64 / 7554 | 52 / 7637 | 64 / 7732 | 63 / 7701 | 63 / 7691 |

With `TS_WATCH_DEBUG=1` in another 64-edit session, watch replaced
storage ten times with and without emit. Build watch replaced it seven
times without emit and ten with emit. Median reserved capacity at
replacement ranged from 14.33 to 16.98 MiB. Ordinary saves took
108–116 ms at the median. A replacement added about 5–8 ms.

I also ran 256 saves per mode with debug logging during unrelated
compilation, so I used this run only to check retention and outputs.
All saves produced the expected diagnostic or clean result. One extra
notification produced a second report in ordinary watch without emit.
Arenas were replaced 28–42 times. RSS could still increase after 64
saves. Peak RSS reached 60.39 and 60.52 MiB in ordinary watch without
and with emit and 84.09 and 75.67 MiB in build watch. Releasing a graph
does not force the allocator to return all its pages.

### Library parsing and editor results

The watcher and standalone language server can defer members of the
exact bundled declarations. For a library with the same source, script
kind and parse options, the first parse saves the input context, end
position, flags and counts of each isolated member probe. Reopening
checks the context again before applying the result. It builds fresh
syntax and binds the symbols in the new graph. A different editor buffer
uses an ordinary parse. The API keeps its existing eager parse. Set
`TSRS_LAZY_DTS=0` or `off` to disable this optimization.

The public node count includes members that have not been materialized.
The editor excludes them when estimating the live and discarded syntax
for its next graph replacement. Its minimum remains 12,288 nodes. File
and checker graphs now use separate chunks for sessions that replace
syntax. A surviving checker allocation can no longer pin a shared slab
full of obsolete files.

The reference for the following tables is the original compiler at
`9cb24ea7c20d`. Each server ran a warmup before the timed sessions.
The editor alternated diagnostic requests on a two-file project.
The runs used five repetitions through 800 edits and four for 2,000.
On the long workload the earlier borrowed graph build used 71.54 MiB,
took 1,006 ms and ran 13.00 billion instructions. Rebuilding earlier
recovers most of the memory difference at a cost in time and instructions.
The small workload improved in all three measures.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 4.196 → 1.803 (−57.03%) | 46.09 → 43.03 (−6.64%) | 339.8 → 199.9 (−41.16%) |
| 400, large | 3.573 → 3.323 (−6.99%) | 48.53 → 48.92 (+0.80%) | 250.8 → 265.6 (+5.92%) |
| 2,000, large | 16.953 → 15.896 (−6.23%) | 49.33 → 50.28 (+1.93%) | 1177.9 → 1188.1 (+0.86%) |

The snapshot API comparison used seven repetitions for the 300 and
60 edit runs, six for 80, five with libraries and four for the longest
run. Requests alternated a valid initializer and a type error. Output
digests and exit codes agreed. Peak RSS and instructions fell in all
five workloads. Three short runs took slightly longer.

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.865 → 1.621 (−13.08%) | 20.66 → 17.72 (−14.22%) | 157.4 → 159.4 (+1.25%) |
| 80 × 600 | 1.654 → 1.595 (−3.55%) | 22.05 → 19.84 (−10.02%) | 116.1 → 116.6 (+0.40%) |
| 60 × 1,200 | 2.313 → 2.279 (−1.49%) | 24.41 → 23.38 (−4.23%) | 147.9 → 150.6 (+1.84%) |
| 120 × 250 with library | 47.883 → 2.744 (−94.27%) | 136.94 → 77.20 (−43.62%) | 3408.2 → 204.1 (−94.01%) |
| 2,500 × 100 | 13.345 → 11.115 (−16.71%) | 22.74 → 17.63 (−22.50%) | 1184.5 → 1115.8 (−5.80%) |

### Single compilations

The ten public projects ran the original compiler, a previous borrowed
graph build and both versions of the watch changes in rotation with one
warmup per mode, two single-checker runs for instructions and four
default runs for RSS and time. Output and status matched across all 320
invocations. The median changes against the original were +1.52%
instructions, −2.18% RSS and +4.17% time. VS Code and Sentry still
used more memory. Separating the chunks alone changed the medians by
−0.03%, +0.30% and +0.09%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.77 → 71.77 (+1.41%) | 1867.9 → 2042.8 (+9.36%) | 889.2 → 925.8 (+4.11%) |
| xstate-main | 5.38 → 5.47 (+1.63%) | 223.7 → 216.9 (−3.01%) | 115.2 → 120.1 (+4.23%) |
| webpack | 9.16 → 9.49 (+3.63%) | 442.0 → 404.8 (−8.40%) | 141.8 → 147.5 (+4.02%) |
| Compiler | 1.49 → 1.50 (+0.11%) | 73.8 → 72.9 (−1.23%) | 60.7 → 63.1 (+3.82%) |
| Compiler-Unions | 2.53 → 2.51 (−0.65%) | 78.9 → 77.6 (−1.66%) | 87.3 → 93.8 (+7.46%) |
| supabase-studio | 39.85 → 38.80 (−2.65%) | 1418.2 → 1359.8 (−4.11%) | 756.3 → 779.4 (+3.06%) |
| mikro-orm | 36.98 → 37.98 (+2.69%) | 1444.8 → 1386.3 (−4.05%) | 559.4 → 609.5 (+8.95%) |
| drizzle-orm | 5.24 → 5.45 (+3.93%) | 474.0 → 461.3 (−2.69%) | 146.3 → 167.8 (+14.65%) |
| date-fns | 4.21 → 4.22 (+0.27%) | 169.5 → 167.4 (−1.24%) | 126.9 → 133.1 (+4.95%) |
| sentry | 72.69 → 75.40 (+3.73%) | 1920.1 → 1925.2 (+0.26%) | 1140.0 → 1163.1 (+2.03%) |

### Verification

Both candidates passed 1,088 integration checks with four ignored.
The three runs of 15,854 compiler variants kept the three known
differences with shared checks, three with forced lazy lists and five
in fast mode. All 262 regressions passed with poisoning. FourSlash
passed 4,243 with 408 skipped. The versioned build passed 22 native
watch tests and 98 execution and incremental cases. Cross-target checks
covered the two WASI targets, Linux and Windows with default and plain
pointers. The project integration case compares the trees, node and identifier counts and diagnostics of the
bundled libraries before and after replay against eager parsing.

## Releasing canceled checkers with outstanding clients

Published types already borrow program storage. A direct checkout also
owns a region for client allocations and cleanup callbacks. Keep that
region alive for leases and for pinned or escaped data. Free the
checker's private tables as soon as the pool discards the checker,
before taking the instance lock. Two pool cases failed on the old
implementation because it kept an extra strong reference to the host.
They now verify the release, region cleanup and access to a published
literal after the last lease ends.

A temporary driver checked 625 generic declarations and canceled a
second file on the same checker, 36 times per process. It read the
retained type after disposal. Both release builds included the same
driver. After a warmup the builds alternated order across ten pairs.
“Held” keeps the request contexts, “pinned” takes a checkout without a
lease and “free” drops the contexts immediately. Counts show pairs
where the new measurement was lower. Peak RSS fell by about 7.2 MiB in
both retention cases. The driver showed no consistent time advantage.

| Client | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| held | 1.0021 → 0.9974 (−0.47%, 10/10) | 43.52 → 36.30 (−16.59%, 10/10) | 61.2 → 61.7 (+0.89%, 2/10) |
| pinned | 0.9996 → 0.9954 (−0.43%, 10/10) | 43.44 → 36.25 (−16.55%, 10/10) | 61.0 → 60.9 (−0.23%, 5/10) |
| free | 0.9982 → 0.9979 (−0.02%, 10/10) | 36.25 → 36.22 (−0.09%, 8/10) | 61.1 → 61.8 (+1.12%, 2/10) |

The CLI comparison used the same builds and the original
`9cb24ea7c20d` on the M3 Max with full symbols and no stripping.
After a warmup per mode, three single-checker and six default runs
rotated across the builds. The table compares just the disposal change.
Median instructions were flat, RSS changed by −0.14% and time by +0.36%.
Against the original compiler the median changes were +2.14%, −1.92%
and +5.81%. All 330 invocations matched in output and status.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.88 → 71.86 (−0.02%) | 2054.3 → 2050.1 (−0.20%) | 903.9 → 904.3 (+0.05%) |
| xstate-main | 5.47 → 5.48 (+0.13%) | 217.3 → 217.4 (+0.06%) | 121.7 → 122.5 (+0.61%) |
| webpack | 9.38 → 9.39 (+0.11%) | 404.6 → 401.9 (−0.67%) | 147.4 → 149.1 (+1.18%) |
| Compiler | 1.50 → 1.50 (−0.17%) | 73.0 → 73.1 (+0.02%) | 61.0 → 60.1 (−1.55%) |
| Compiler-Unions | 2.52 → 2.52 (−0.01%) | 78.4 → 78.1 (−0.29%) | 91.8 → 91.9 (+0.10%) |
| supabase-studio | 38.27 → 38.29 (+0.04%) | 1350.8 → 1351.0 (+0.02%) | 798.2 → 808.1 (+1.25%) |
| mikro-orm | 38.03 → 38.03 (+0.01%) | 1401.6 → 1395.9 (−0.41%) | 614.2 → 628.2 (+2.28%) |
| drizzle-orm | 5.45 → 5.45 (+0.00%) | 456.3 → 455.2 (−0.25%) | 157.1 → 154.7 (−1.50%) |
| date-fns | 4.23 → 4.21 (−0.45%) | 168.0 → 168.2 (+0.11%) | 132.9 → 132.3 (−0.46%) |
| sentry | 74.92 → 74.82 (−0.13%) | 1935.3 → 1933.9 (−0.07%) | 1160.8 → 1190.9 (+2.60%) |

All 213 project cases passed. Both disposal cases also passed 42
repetitions with varying thread counts. The wider run passed 1,084 Rust
cases with four ignored and 262 poisoned regressions. The three modes
each covered 15,854 compiler variants with the same three checked,
three forced-lazy and five fast differences. FourSlash passed 4,243
cases with 408 skipped.

## Remembering apparent type decisions

Two spare bytes next to the type's payload tag say whether the type
already is its apparent or reduced apparent type. Both answers depend
on the immutable type flags and the mapped bit at construction. A
debug assertion checks the mapped bit on every object flags update.
Lazy object flags and the payload remain in their existing locations.
The shared typed record label still validates its discriminator and
retains a boolean as its default metadata type.

Four unstripped release builds with full symbols ran in rotating order
on the M3 Max. Against the packed borrow build the median changes were
−0.13% instructions, +0.01% RSS and +0.54% time. Against the original
`9cb24ea7c20d` they were +2.27%, −1.86% and +4.64%. Each mode had a
warmup, with two single-checker runs for instructions and four default
runs for RSS and time. All 320 invocations matched in output and status.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.25 → 72.64 (+0.54%) | 2053.7 → 2050.4 (−0.16%) | 908.8 → 917.4 (+0.96%) |
| xstate-main | 5.48 → 5.47 (−0.07%) | 217.6 → 218.0 (+0.16%) | 124.0 → 121.4 (−2.13%) |
| webpack | 9.44 → 9.43 (−0.11%) | 402.6 → 403.5 (+0.23%) | 149.8 → 148.8 (−0.67%) |
| Compiler | 1.51 → 1.51 (−0.22%) | 73.2 → 72.8 (−0.47%) | 61.3 → 63.2 (+2.99%) |
| Compiler-Unions | 2.52 → 2.52 (−0.14%) | 78.0 → 78.3 (+0.36%) | 91.4 → 92.3 (+0.99%) |
| supabase-studio | 38.45 → 38.35 (−0.25%) | 1352.6 → 1354.2 (+0.12%) | 787.1 → 798.4 (+1.43%) |
| mikro-orm | 38.08 → 38.01 (−0.17%) | 1384.3 → 1392.9 (+0.62%) | 628.6 → 629.4 (+0.13%) |
| drizzle-orm | 5.47 → 5.46 (−0.09%) | 453.1 → 444.8 (−1.83%) | 158.1 → 157.1 (−0.64%) |
| date-fns | 4.24 → 4.24 (−0.09%) | 168.0 → 167.5 (−0.33%) | 130.2 → 134.1 (+3.00%) |
| sentry | 75.16 → 75.00 (−0.22%) | 1935.1 → 1933.2 (−0.10%) | 1177.4 → 1148.0 (−2.49%) |

In a longer comparison the median changes were −0.11% instructions,
−0.17% peak RSS and +0.03% elapsed time. The instruction reduction
repeated on all six projects. The three builds rotated through one warmup
per mode, six single-checker and twelve default runs each. Output and
status matched across all 360 invocations.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.21 → 72.10 (−0.15%) | 2052.9 → 2052.0 (−0.04%) | 936.7 → 941.7 (+0.53%) |
| webpack | 9.43 → 9.42 (−0.08%) | 403.7 → 403.3 (−0.09%) | 151.4 → 149.9 (−0.97%) |
| Compiler-Unions | 2.52 → 2.52 (−0.10%) | 77.9 → 78.0 (+0.17%) | 92.1 → 93.3 (+1.30%) |
| supabase-studio | 38.40 → 38.36 (−0.12%) | 1354.9 → 1351.3 (−0.26%) | 813.0 → 853.0 (+4.92%) |
| mikro-orm | 38.08 → 38.01 (−0.19%) | 1393.7 → 1388.4 (−0.38%) | 631.5 → 627.8 (−0.59%) |
| drizzle-orm | 5.47 → 5.46 (−0.11%) | 457.3 → 455.5 (−0.40%) | 160.7 → 159.9 (−0.48%) |

The editor and API cases used four to seven rounds after warmup.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.765 → 1.762 (−0.14%) | 47.23 → 47.36 (+0.26%) | 202.9 → 200.8 (−1.05%) |
| 400, large | 2.746 → 2.746 (−0.00%) | 67.44 → 67.88 (+0.65%) | 220.9 → 218.1 (−1.24%) |
| 2,000, large | 13.037 → 13.032 (−0.04%) | 71.52 → 71.91 (+0.56%) | 1036.9 → 1005.6 (−3.03%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.601 → 1.603 (+0.11%) | 17.80 → 17.80 (+0.00%) | 150.1 → 149.4 (−0.47%) |
| 80 × 600 | 1.598 → 1.597 (−0.05%) | 20.06 → 20.05 (−0.08%) | 113.5 → 113.8 (+0.30%) |
| 60 × 1,200 | 2.284 → 2.284 (+0.02%) | 23.78 → 23.78 (+0.00%) | 149.1 → 149.6 (+0.28%) |
| 120 × 250 with library | 2.742 → 2.738 (−0.16%) | 80.39 → 80.03 (−0.45%) | 209.6 → 203.1 (−3.10%) |
| 2,500 × 100 | 11.058 → 11.051 (−0.06%) | 17.69 → 17.70 (+0.04%) | 1085.0 → 1093.7 (+0.80%) |

The compiler run passed 1,083 Rust cases with four ignored and 262
poisoned regression cases. Each of the three modes covered 15,854
compiler variants. There were three known differences in checked mode,
three with forced lazy declarations and five in fast mode. FourSlash
passed 4,243 cases with 408 skipped. All 11 typed record cases passed
strict-provenance Miri under both Stacked and Tree Borrows in compressed,
poisoned and plain builds.

## Reusing slice padding in the compressed arena

Each compressed record already needs an eight-byte boundary. The
allocator now maintains that alignment at the cursor. When a slice ends
four bytes short of a boundary the arena remembers the padding. A
subsequent four-byte slice can occupy it without moving the cursor.
An over-aligned record still takes the normal alignment path. Plain
pointers retain the previous layout.

The spare is part of a live chunk below its high-water mark. A trim
can only release storage above that mark. The allocator consumes the
spare before publishing the slice. The publication audit still records
the actual lengths of the two slices separately. A control build that
aligned the cursor without reusing padding increased peak RSS on nine
of ten projects.

I compared the allocator with the packed borrow build on the M3 Max,
with full release symbols, no stripping and matching checker counts.
After a warmup in each mode four builds rotated through two single-checker
runs for instructions and four default runs for RSS and time. Output
and status matched over 320 invocations. Median changes were +0.01%
instructions, −0.51% peak RSS and −0.97% elapsed time. Against the
original `9cb24ea7c20d` they were +2.39%, −1.75% and +4.35%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.20 → 72.23 (+0.05%) | 2053.7 → 2042.7 (−0.53%) | 964.5 → 905.7 (−6.09%) |
| xstate-main | 5.48 → 5.48 (−0.02%) | 218.3 → 217.0 (−0.58%) | 122.6 → 122.5 (−0.12%) |
| webpack | 9.43 → 9.44 (+0.14%) | 402.8 → 400.5 (−0.56%) | 153.2 → 150.9 (−1.51%) |
| Compiler | 1.51 → 1.51 (−0.09%) | 73.1 → 72.8 (−0.48%) | 62.8 → 62.5 (−0.52%) |
| Compiler-Unions | 2.52 → 2.52 (+0.02%) | 78.1 → 77.9 (−0.21%) | 92.6 → 92.3 (−0.41%) |
| supabase-studio | 38.42 → 38.96 (+1.40%) | 1349.6 → 1353.1 (+0.26%) | 796.2 → 791.8 (−0.55%) |
| mikro-orm | 38.17 → 38.16 (−0.03%) | 1386.8 → 1376.4 (−0.75%) | 613.2 → 621.9 (+1.42%) |
| drizzle-orm | 5.47 → 5.47 (+0.03%) | 457.3 → 455.3 (−0.45%) | 162.5 → 158.9 (−2.19%) |
| date-fns | 4.24 → 4.24 (−0.13%) | 167.7 → 168.6 (+0.55%) | 137.3 → 131.2 (−4.48%) |
| sentry | 75.14 → 75.14 (−0.01%) | 1941.4 → 1926.8 (−0.75%) | 1170.1 → 1153.8 (−1.39%) |

The repeat used three rotating builds and six single-checker and twelve
default runs per build after warmup. Output and status matched over 360
invocations. Peak RSS was lower on all six projects, with a median
change of −0.41%. Instructions moved +0.03% and time +0.18%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.21 → 72.24 (+0.05%) | 2052.9 → 2043.6 (−0.45%) | 936.7 → 934.9 (−0.19%) |
| webpack | 9.43 → 9.43 (+0.00%) | 403.7 → 402.5 (−0.28%) | 151.4 → 146.4 (−3.33%) |
| Compiler-Unions | 2.52 → 2.52 (+0.02%) | 77.9 → 77.8 (−0.07%) | 92.1 → 92.9 (+0.83%) |
| supabase-studio | 38.40 → 38.39 (−0.02%) | 1354.9 → 1349.8 (−0.37%) | 813.0 → 823.8 (+1.32%) |
| mikro-orm | 38.08 → 38.09 (+0.04%) | 1393.7 → 1379.1 (−1.05%) | 631.5 → 629.2 (−0.36%) |
| drizzle-orm | 5.47 → 5.47 (+0.06%) | 457.3 → 451.9 (−1.17%) | 160.7 → 161.6 (+0.56%) |

The editor and API cases used four to seven rounds after warmup.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.767 → 1.765 (−0.11%) | 47.13 → 47.42 (+0.63%) | 198.0 → 204.2 (+3.10%) |
| 400, large | 2.745 → 2.743 (−0.07%) | 67.53 → 67.58 (+0.07%) | 218.0 → 218.6 (+0.27%) |
| 2,000, large | 13.020 → 13.010 (−0.08%) | 71.58 → 71.29 (−0.40%) | 1008.0 → 1001.0 (−0.69%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.604 → 1.601 (−0.15%) | 17.80 → 17.73 (−0.35%) | 148.2 → 150.2 (+1.38%) |
| 80 × 600 | 1.596 → 1.596 (−0.02%) | 20.05 → 19.97 (−0.43%) | 114.7 → 115.8 (+0.95%) |
| 60 × 1,200 | 2.284 → 2.282 (−0.10%) | 23.78 → 23.64 (−0.59%) | 152.3 → 150.1 (−1.44%) |
| 120 × 250 with library | 2.736 → 2.739 (+0.09%) | 80.13 → 79.61 (−0.64%) | 198.7 → 199.2 (+0.23%) |
| 2,500 × 100 | 11.058 → 11.052 (−0.06%) | 17.70 → 17.61 (−0.53%) | 1108.5 → 1021.7 (−7.84%) |

The isolated compiler run passed 1,084 Rust cases with four ignored and
262 regression cases under poisoning. Each compiler run covered 15,854
variants, with three known differences in checked mode, three with forced
lazy declarations and four in fast mode. FourSlash passed 4,243 cases
with 408 skipped. Strict-provenance Miri passed 37 cases under Stacked
and Tree Borrows with and without poisoning. The two focused cases also
exercise chunk growth, trimming and reusing a spare in an earlier chunk
under both borrow models in compressed, poisoned and plain builds.

## Keeping the first symbol lookup result

The linear symbol tables now pass their occupied slice to one search
function when the table variant is known. A long key comparison reuses
the candidate name and handle. On a collision the linear tables resume
at the next slot and the index skips the candidate already compared.
The [earlier experiment](#direct-symbol-lookup-experiment) specialized
the loop for three different buffer capacities. Here the loop takes
a slice, and the long-name path also avoids a second table lookup.

The following measurements isolate the lookup change against the
cleanup queue build. Four full-symbol, unstripped release builds ran
in rotating order on the M3 Max. Each mode had a warmup. Instructions
use two single-checker runs and peak RSS and time use four default
runs per build. Output and exit status matched across 320 invocations.
Median changes were −0.25% instructions, +0.06% RSS and +0.67% time.
Against the original `9cb24ea7c20d` they were +2.43%, −1.76% and
+4.68% respectively.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.36 → 72.13 (−0.32%) | 2055.1 → 2053.6 (−0.07%) | 895.7 → 913.5 (+1.99%) |
| xstate-main | 5.49 → 5.48 (−0.14%) | 218.1 → 217.9 (−0.08%) | 120.8 → 121.2 (+0.31%) |
| webpack | 9.47 → 9.43 (−0.44%) | 404.5 → 405.5 (+0.23%) | 141.1 → 146.6 (+3.84%) |
| Compiler | 1.51 → 1.51 (+0.01%) | 73.0 → 73.0 (+0.11%) | 63.1 → 60.6 (−3.91%) |
| Compiler-Unions | 2.53 → 2.52 (−0.23%) | 77.8 → 77.9 (+0.21%) | 92.6 → 91.1 (−1.64%) |
| supabase-studio | 38.49 → 38.38 (−0.27%) | 1357.8 → 1358.6 (+0.06%) | 838.7 → 801.1 (−4.48%) |
| mikro-orm | 38.26 → 38.18 (−0.20%) | 1378.6 → 1392.3 (+0.99%) | 634.0 → 625.3 (−1.37%) |
| drizzle-orm | 5.51 → 5.49 (−0.29%) | 454.8 → 455.0 (+0.06%) | 155.3 → 159.4 (+2.63%) |
| date-fns | 4.25 → 4.25 (+0.03%) | 167.6 → 167.6 (+0.01%) | 132.3 → 133.7 (+1.04%) |
| sentry | 75.55 → 74.75 (−1.06%) | 1943.8 → 1934.0 (−0.50%) | 1159.9 → 1193.2 (+2.86%) |

A longer repeat used six single-checker and twelve default runs per
build. The medians were −0.21% instructions, +0.12% RSS and −0.88%
time. The instruction reduction repeated on all four projects. The
wall times varied more than the instruction counts across runs.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| webpack | 9.46 → 9.42 (−0.37%) | 403.9 → 404.6 (+0.18%) | 147.5 → 146.0 (−0.98%) |
| Compiler-Unions | 2.53 → 2.53 (−0.16%) | 78.1 → 78.0 (−0.02%) | 91.7 → 90.6 (−1.15%) |
| drizzle-orm | 5.50 → 5.49 (−0.26%) | 456.6 → 458.4 (+0.39%) | 160.9 → 159.6 (−0.78%) |
| date-fns | 4.24 → 4.23 (−0.11%) | 167.8 → 167.9 (+0.07%) | 132.4 → 132.0 (−0.35%) |

The three editor cases and five API cases used four to seven rounds
after warmup against the same cleanup queue build.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.761 → 1.760 (−0.05%) | 45.92 → 45.98 (+0.14%) | 200.8 → 199.9 (−0.41%) |
| 400, large | 2.748 → 2.746 (−0.07%) | 67.59 → 67.13 (−0.69%) | 226.2 → 217.3 (−3.93%) |
| 2,000, large | 13.043 → 13.033 (−0.07%) | 71.55 → 71.04 (−0.71%) | 1001.5 → 1001.0 (−0.04%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.606 → 1.605 (−0.08%) | 17.86 → 17.88 (+0.09%) | 149.9 → 149.8 (−0.10%) |
| 80 × 600 | 1.601 → 1.602 (+0.02%) | 20.11 → 20.11 (+0.00%) | 116.1 → 115.0 (−0.90%) |
| 60 × 1,200 | 2.291 → 2.290 (−0.06%) | 23.84 → 23.84 (+0.00%) | 150.3 → 149.7 (−0.45%) |
| 120 × 250 with library | 2.756 → 2.754 (−0.07%) | 80.11 → 80.03 (−0.10%) | 198.4 → 197.5 (−0.49%) |
| 2,500 × 100 | 11.091 → 11.089 (−0.02%) | 17.76 → 17.77 (+0.04%) | 1072.5 → 1039.4 (−3.09%) |

A new integration case checks two distinct keys with an equal 32-bit
symbol hash through promotion, alias replacement and deletion. It
passed alongside long-key collision and table reuse cases in Miri
under Stacked and Tree Borrows with compressed, poisoned and plain
pointers. The isolated compiler run passed 1,077 Rust cases with
four ignored and 262 poisoned regression cases. The three 15,854-case
runs had three known differences in checked mode, three with forced
lazy declarations and five in fast mode. FourSlash passed 4,243
cases with 408 skipped.

## Checking an AST projection once

The generated accessors now ask the typed record for its payload once.
A wrong variant still reports the accessor and actual syntax kind.
The accessor for an empty payload still checks the tag before returning a
constant. An `IdentifierRef` keeps the checked payload alongside the node
that supplies its source range. This two-reference view is temporary.
The stored identifier has the same size.

I measured the accessors separately against the build just after the
cleanup queue change, before the packed borrow and batch changes below.
The four binaries ran in rotating order with full release symbols and no
stripping on the M3 Max. Each had one warmup followed by two runs with
one checker for instructions and four with the default count for memory
and time. Output and status agreed in each mode over 320 invocations.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.91 → 73.24 (+0.45%) | 2054.4 → 2051.6 (−0.14%) | 962.2 → 1039.4 (+8.03%) |
| xstate-main | 5.50 → 5.49 (−0.22%) | 218.0 → 217.6 (−0.23%) | 131.3 → 122.2 (−6.90%) |
| webpack | 9.45 → 9.43 (−0.18%) | 406.8 → 401.8 (−1.21%) | 155.4 → 148.1 (−4.73%) |
| Compiler | 1.51 → 1.51 (−0.50%) | 73.0 → 73.0 (−0.01%) | 64.6 → 61.3 (−5.12%) |
| Compiler-Unions | 2.53 → 2.52 (−0.29%) | 78.0 → 78.1 (+0.13%) | 92.8 → 93.3 (+0.62%) |
| supabase-studio | 38.47 → 38.82 (+0.92%) | 1357.8 → 1363.0 (+0.38%) | 801.8 → 802.5 (+0.10%) |
| mikro-orm | 38.24 → 38.21 (−0.09%) | 1386.8 → 1389.1 (+0.16%) | 620.0 → 619.8 (−0.04%) |
| drizzle-orm | 5.50 → 5.50 (−0.17%) | 461.3 → 456.9 (−0.94%) | 160.3 → 159.2 (−0.69%) |
| date-fns | 4.24 → 4.24 (+0.02%) | 168.1 → 167.8 (−0.22%) | 129.1 → 129.7 (+0.48%) |
| sentry | 75.57 → 74.85 (−0.95%) | 1939.7 → 1938.4 (−0.07%) | 1190.1 → 1166.7 (−1.97%) |

The median changes were −0.17% instructions, −0.10% peak RSS and −0.37%
elapsed time. Against the original `9cb24ea7c20d` they were +2.48%,
−1.66% and +5.27%. Here is the repeat against the cleanup queue build,
with three single-checker runs and twelve default runs. The 408
invocations agreed on output and status. Instructions fell on all six
projects, with median changes of −0.24% instructions, +0.03% peak RSS
and +0.48% time. VS Code’s first measured slowdown did not repeat.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.37 → 72.20 (−0.23%) | 2055.1 → 2052.8 (−0.12%) | 951.8 → 944.0 (−0.83%) |
| xstate-main | 5.49 → 5.48 (−0.19%) | 217.5 → 217.8 (+0.09%) | 122.1 → 122.4 (+0.26%) |
| webpack | 9.45 → 9.43 (−0.26%) | 405.6 → 403.3 (−0.57%) | 146.7 → 148.8 (+1.44%) |
| Compiler | 1.51 → 1.50 (−0.38%) | 73.1 → 73.0 (−0.04%) | 61.2 → 62.5 (+2.19%) |
| Compiler-Unions | 2.53 → 2.52 (−0.25%) | 77.9 → 78.1 (+0.26%) | 91.6 → 91.1 (−0.53%) |
| supabase-studio | 38.45 → 38.38 (−0.17%) | 1353.8 → 1356.4 (+0.19%) | 807.7 → 813.4 (+0.70%) |

The same isolated change reduced instructions on all three editor cases
and four of five API cases. The API used 0.09 to 0.30 MiB more memory.
The measurements used four to seven rounds after warmup.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.764 → 1.762 (−0.11%) | 45.88 → 46.02 (+0.31%) | 201.8 → 201.8 (+0.03%) |
| 400, large | 2.751 → 2.744 (−0.27%) | 67.06 → 67.63 (+0.84%) | 218.5 → 216.1 (−1.08%) |
| 2,000, large | 13.037 → 12.970 (−0.51%) | 74.78 → 71.69 (−4.14%) | 1025.3 → 1005.1 (−1.97%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.605 → 1.600 (−0.27%) | 17.86 → 17.95 (+0.52%) | 150.2 → 149.6 (−0.42%) |
| 80 × 600 | 1.599 → 1.591 (−0.53%) | 20.10 → 20.22 (+0.58%) | 114.4 → 115.1 (+0.66%) |
| 60 × 1,200 | 2.291 → 2.274 (−0.73%) | 23.84 → 23.94 (+0.39%) | 149.3 → 150.0 (+0.49%) |
| 120 × 250 with library | 2.747 → 2.756 (+0.31%) | 79.86 → 80.16 (+0.37%) | 200.1 → 199.5 (−0.29%) |
| 2,500 × 100 | 11.088 → 11.028 (−0.53%) | 17.76 → 17.85 (+0.53%) | 1104.0 → 1095.2 (−0.79%) |

The isolated compiler run passed 1,077 Rust cases with four ignored.
The three 15,854-case runs had three known differences in checked mode,
three with forced lazy declarations and five in fast mode. All 262
poisoned regressions passed. FourSlash passed 4,243 cases with 408
skipped. After combining the accessor and packed borrow changes I
regenerated the AST from the pinned checkout and checked identifier
creation, links, tags and text under both Miri borrow models with
compressed, poisoned and plain pointers.

## Deriving thread safety for packed borrows

A packed slice keeps its original pointer, including its provenance, in
a private immutable atomic word on 64-bit targets. A shared borrow of
the element slice and optional overflow data determines whether Rust
can transfer or share that word. The same rule applies to packed
strings. The atomic load is relaxed because construction finishes
before the descriptor is published. The separate mutable cells retain
their release and acquire operations. The design follows the Rust
Reference rules for [auto traits](https://doc.rust-lang.org/reference/special-types-and-traits.html#auto-traits)
and the standard library’s [strict provenance model](https://doc.rust-lang.org/std/ptr/index.html#strict-provenance).

This removes the last two handwritten thread-safety implementations.
The source audit now lists 81 sites, down from 466 sites and 29
manual implementations at `9cb24ea7c20d`. There are 21 sites in
allocation and pointer storage and 60 at system or FFI boundaries.
The AST, binder, parser, checker, compiler and language services
forbid unsafe code. The low-level library still contains unsafe code.

The Rust types `ThinSlice` and `PackedStr` now implement `Clone` and
their readers borrow the descriptor. They no longer implement `Copy`.
A standalone optional slice can take two words on 64-bit platforms.
Shared optional slice cells still take one. A node list stores a lazy
or missing list in the same overflow representation as a long slice,
keeping the regular list at 16 bytes. Import cache keys borrow the
name descriptor from the literal where possible. The pseudo-checker
keeps its copied entries in its own graph.

The integration cases cover thread transfer, long and byte-aligned
slices, alternatives and lazy lists. Fifteen positive and negative rustc probes
verified the lifetime and thread bounds in both pointer modes. Strict-provenance Miri
ran under Stacked Borrows and Tree Borrows with compressed pointers,
with poisoning, and with plain pointers.

The checked, forced-lazy and fast compiler runs covered 15,854 cases
each with the expected three, three and five differences. All 262
poisoned regression invocations passed. The Rust selection passed
1,083 cases with four ignored. The pinned Go language service suite
passed 4,243 with 408 skipped. The editor and API replay traces
matched the pinned Go compiler.
The upstream Node API suite passed 1,178 cases with four skipped, two
TODOs and three soft mismatches. An earlier scratch binary reported two
extra incremental builds. That binary carried an unknown revision, which
disables cache reuse. Rebuilding the same sources with the checkout’s
Git revision and verifying that stamp in the executable resolved both
differences. Lint passed 156 integration cases and 8,829 imported
baselines, with 26 upstream skips.

Two shorter comparisons isolated the changes. Ten projects with a warmup,
two measured runs with one checker and four at the default count compared
the packed borrows and pseudo-checker ownership against the control for
typed batches. The median changes were −0.01% instructions, +0.10% peak RSS
and +1.29% elapsed time. Repeating four projects with three single-checker
runs and twelve default runs measured −0.09%, −0.21% and −0.27% respectively.
Peak RSS fell on all four. Drizzle rose 0.78% in the first comparison and
fell 0.70% on repeat. The batch-only build in the repeat used 0.99% less
peak memory on Drizzle. Its VS Code instruction median rose 1.22%. Individual
runs of the same binaries on that project sometimes differed by over
a billion instructions.

The combined build added the checker batches, the pseudo-checker owner
and these packed borrows to the build after the cleanup queue change.
The table compares that control with the combined build. Four versions
ran in rotating order with full debug symbols and no stripping on the
M3 Max. Each mode had a warmup followed by two runs with one checker
or four with the default count. All 320 invocations agreed on output
and exit status within a mode.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.36 → 72.16 (−0.28%) | 2055.1 → 2050.2 (−0.24%) | 895.7 → 905.0 (+1.04%) |
| xstate-main | 5.49 → 5.48 (−0.18%) | 218.1 → 217.4 (−0.32%) | 120.8 → 121.5 (+0.59%) |
| webpack | 9.47 → 9.44 (−0.33%) | 404.5 → 402.5 (−0.50%) | 141.1 → 150.3 (+6.50%) |
| Compiler | 1.51 → 1.51 (−0.26%) | 73.0 → 72.8 (−0.17%) | 63.1 → 62.6 (−0.79%) |
| Compiler-Unions | 2.53 → 2.53 (−0.16%) | 77.8 → 77.9 (+0.13%) | 92.6 → 92.9 (+0.28%) |
| supabase-studio | 38.49 → 38.42 (−0.17%) | 1357.8 → 1352.7 (−0.37%) | 838.7 → 802.1 (−4.36%) |
| mikro-orm | 38.26 → 38.08 (−0.45%) | 1378.6 → 1379.3 (+0.05%) | 634.0 → 624.2 (−1.54%) |
| drizzle-orm | 5.51 → 5.65 (+2.57%) | 454.8 → 450.6 (−0.91%) | 155.3 → 159.2 (+2.51%) |
| date-fns | 4.25 → 4.25 (−0.06%) | 167.6 → 167.1 (−0.30%) | 132.3 → 133.1 (+0.59%) |
| sentry | 75.55 → 75.01 (−0.71%) | 1943.8 → 1942.6 (−0.06%) | 1159.9 → 1171.3 (+0.98%) |

The medians across projects were −0.22% instructions, −0.27% RSS
and +0.59% time. The two measured single-checker runs on Drizzle used
more instructions than the control. The same binary used 5.47 billion
on warmup and 5.64 and 5.65 billion on the measured runs.
Against the original compiler at `9cb24ea7c20d` the medians were
+2.44% instructions, −1.96% RSS and +5.22% time. Time increased
on all ten. Peak memory rose 9.27% on VS Code and 1.70% on Sentry.

In the same comparison with the cleanup queue build, the editor
used slightly fewer instructions and more memory. The API used fewer
instructions on all five workloads. Each trace ran four to seven
measured times after warmup.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.761 → 1.760 (−0.10%) | 45.92 → 47.27 (+2.93%) | 200.8 → 210.0 (+4.60%) |
| 400, large | 2.748 → 2.746 (−0.08%) | 67.59 → 67.84 (+0.37%) | 226.2 → 219.7 (−2.89%) |
| 2,000, large | 13.043 → 13.026 (−0.13%) | 71.55 → 72.49 (+1.32%) | 1001.5 → 1016.1 (+1.46%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.606 → 1.601 (−0.32%) | 17.86 → 17.80 (−0.35%) | 149.9 → 148.3 (−1.10%) |
| 80 × 600 | 1.601 → 1.598 (−0.20%) | 20.11 → 20.05 (−0.31%) | 116.1 → 113.3 (−2.37%) |
| 60 × 1,200 | 2.291 → 2.284 (−0.30%) | 23.84 → 23.78 (−0.26%) | 150.3 → 148.1 (−1.45%) |
| 120 × 250 with library | 2.756 → 2.751 (−0.17%) | 80.11 → 80.39 (+0.35%) | 198.4 → 196.1 (−1.19%) |
| 2,500 × 100 | 11.091 → 11.081 (−0.09%) | 17.76 → 17.70 (−0.35%) | 1072.5 → 1018.2 (−5.06%) |

## Reserving typed checker records

The checker can now reserve 32 slots at a time for common payloads,
signatures and symbols. Each batch owns only its unwritten tail. Writing
one slot splits it from that tail before the caller can borrow it. Moving
the checker transfers the tail without moving any of the published records.
Each fork starts with independent batches. Values with destructors, zero-sized
records and records larger than 128 bytes still use the individual
typed writer. A symbol belongs to the file graph even when the shorter
lived checker creates it.

An early version kept the mutable tail directly inside a movable cell.
Miri found an invalidated borrow when moving a partly used batch. Keeping
the cell in its own box preserves the borrow across a move. The integration
cases exercise moving a writer and reading its old handles, filling another
batch, typed destruction, and sharing the data of a symbol. The API check
now compares type and symbol counts as well as reserved bytes on repeated
requests. One new bigint can occupy an existing slot. More than a batch of
new bigints must grow the arena.

The comparison used four interleaved builds with full release symbols and
no stripping on the M3 Max. After warmup I measured instructions twice with
one checker and peak RSS and time four times with the default checker
count. Output and status agreed within each mode on all 320 runs. Below
are the control followed by the same code with batches enabled.
The change to keyword ownership in the pseudo-checker followed these builds.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.90 → 72.72 (−0.25%) | 2054.1 → 2052.6 (−0.07%) | 903.1 → 919.7 (+1.84%) |
| xstate-main | 5.51 → 5.48 (−0.39%) | 217.5 → 217.5 (+0.01%) | 122.0 → 120.6 (−1.15%) |
| webpack | 9.46 → 9.44 (−0.22%) | 404.8 → 403.9 (−0.24%) | 146.4 → 143.8 (−1.80%) |
| Compiler | 1.51 → 1.51 (−0.17%) | 73.1 → 73.0 (−0.18%) | 62.6 → 62.3 (−0.52%) |
| Compiler-Unions | 2.53 → 2.53 (−0.03%) | 77.8 → 78.0 (+0.23%) | 93.3 → 93.5 (+0.15%) |
| supabase-studio | 38.48 → 38.35 (−0.33%) | 1353.0 → 1354.4 (+0.10%) | 809.2 → 798.5 (−1.32%) |
| mikro-orm | 38.41 → 38.08 (−0.86%) | 1385.0 → 1382.6 (−0.17%) | 613.5 → 616.2 (+0.44%) |
| drizzle-orm | 5.50 → 5.48 (−0.47%) | 452.6 → 460.5 (+1.74%) | 160.1 → 155.6 (−2.76%) |
| date-fns | 4.24 → 4.24 (−0.00%) | 168.0 → 167.6 (−0.22%) | 131.7 → 131.8 (+0.07%) |
| sentry | 75.01 → 74.86 (−0.21%) | 1940.7 → 1936.9 (−0.20%) | 1192.2 → 1268.1 (+6.37%) |

The median changes were −0.23% instructions, −0.12% RSS and −0.23% time.
An earlier run against the build before the cleanup queue change measured
−0.19%, −0.12% and −0.76%. Peak RSS on drizzle-orm rose in both comparisons.
Sentry changed direction between them. Compared with the original
`9cb24ea7c20d`, the second run measured +2.55% instructions, −1.76% peak
RSS and +4.09% elapsed time. VS Code used 9.06% more peak memory and
Sentry used 1.02% more.

Here are the matching editor and API comparisons, with four to seven
measured rounds per case. The editor used more memory in all three.
The API needed fewer instructions for all five workloads.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.758 → 1.759 (+0.07%) | 45.91 → 47.31 (+3.06%) | 213.9 → 200.6 (−6.20%) |
| 400, large | 2.746 → 2.745 (−0.02%) | 66.75 → 67.73 (+1.47%) | 217.8 → 219.0 (+0.59%) |
| 2,000, large | 13.038 → 13.033 (−0.04%) | 71.67 → 72.33 (+0.92%) | 1022.2 → 1014.5 (−0.75%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.604 → 1.602 (−0.10%) | 17.86 → 17.80 (−0.35%) | 149.6 → 148.3 (−0.89%) |
| 80 × 600 | 1.601 → 1.598 (−0.18%) | 20.10 → 20.05 (−0.23%) | 118.5 → 115.0 (−2.93%) |
| 60 × 1,200 | 2.291 → 2.284 (−0.28%) | 23.84 → 23.78 (−0.26%) | 151.2 → 147.4 (−2.51%) |
| 120 × 250 with library | 2.766 → 2.738 (−1.01%) | 79.75 → 80.11 (+0.45%) | 205.9 → 199.5 (−3.14%) |
| 2,500 × 100 | 11.088 → 11.059 (−0.26%) | 17.75 → 17.69 (−0.35%) | 1102.6 → 1059.3 (−3.93%) |

The Rust integration run for these changes passed 1,079 cases with four
ignored. Three 15,854-case runs, including forced lazy parsing and fast
checking, reported only the usual three, three and five known differences.
All 262 poisoning regressions passed, and FourSlash passed 4,243 with
408 skipped. The new storage tests passed Miri with both borrow models.

## Borrowing resolution keys and finishing parsed nodes once

The loader now borrows source paths, module names and type directive
names directly from the file graph. This includes a module name that
the scanner cooked from an escape sequence. An AST handle and its text
have the same owner, even if the host replaces that file. The old
`ProgramOptions::borrow_import_names` opt-in and the pointer range test
are gone. A new integration case replaces a file in both loader modes,
drops the first program and looks up both resolutions by their old keys.

The checker keeps borrowed keys for discriminants, widening contexts
and predicates. A computed name can still need a new string. An alias
that resolves to a differently named property also needs its own copy.

An allocation trace found that 1,547,697 of 1,557,996 property accesses
on VS Code were still created with a provisional range. The parser now
installs the final range and flags on allocation for these accesses,
tokens and fifteen more generated constructors. Constructors for
leaves skip child traversal. Those for parent nodes install links
through the concrete payload. The ordinary factories still support
synthetic nodes and transforms.

### Compiler and editor measurements

I rotated four unstripped release builds with full debug information on
the same M3 Max. Each project had a warmup in each mode, two single-checker
instruction counts and four default-checker memory and time samples.
All 320 runs agreed on output and status within their project and mode.
The two columns below isolate the parser and checker changes with the
resolution change present in both builds. Both precede the new cleanup
queue. Median changes were −0.18% instructions, −0.11% peak RSS and
−0.44% elapsed time. Webpack took 3.72% longer.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.61 → 72.92 (+0.41%) | 2056.0 → 2053.5 (−0.12%) | 911.5 → 905.9 (−0.62%) |
| xstate-main | 5.51 → 5.50 (−0.14%) | 217.3 → 218.0 (+0.32%) | 122.9 → 121.9 (−0.85%) |
| webpack | 9.48 → 9.46 (−0.23%) | 404.3 → 404.4 (+0.03%) | 146.0 → 151.5 (+3.72%) |
| Compiler | 1.52 → 1.51 (−0.34%) | 73.0 → 73.1 (+0.13%) | 61.2 → 59.9 (−2.17%) |
| Compiler-Unions | 2.54 → 2.53 (−0.42%) | 77.9 → 78.0 (+0.06%) | 92.8 → 92.6 (−0.17%) |
| supabase-studio | 38.49 → 38.42 (−0.16%) | 1358.0 → 1348.7 (−0.68%) | 823.5 → 806.9 (−2.02%) |
| mikro-orm | 38.32 → 38.25 (−0.19%) | 1388.4 → 1386.9 (−0.11%) | 620.0 → 618.6 (−0.23%) |
| drizzle-orm | 5.53 → 5.51 (−0.30%) | 464.0 → 453.5 (−2.27%) | 158.7 → 154.1 (−2.84%) |
| date-fns | 4.25 → 4.25 (−0.07%) | 168.9 → 168.2 (−0.41%) | 131.6 → 131.3 (−0.27%) |
| sentry | 75.07 → 75.02 (−0.06%) | 1939.8 → 1935.4 (−0.23%) | 1194.6 → 1203.2 (+0.73%) |

Compared with the build before bundled text sharing, the combined
changes reduced median instructions by 0.18% and peak RSS by 0.26%.
Elapsed time rose 0.28%. Against the original `9cb24ea7c20d` the
corresponding figures were +2.85%, −1.68% and +3.96%. VS Code still
used 9.20% more memory than the original.

I also measured two smaller syntax headers after counting the most
frequent flag combinations and range widths. Both used 16 bytes in
the common case. One used four context bits and the other three with
an extra position bit. Against the same build with the ordinary header,
the two alternatives saved 1.36% and 1.94% median peak memory but added
2.41% and 1.98% instructions. Each slowed nine of ten projects.
Neither landed. The short slice buffer shared by those experiments
also stayed out. Across 22 projects it changed median instructions
by +0.07%, memory by +0.15% and time by +0.68%.

The editor comparisons below use the original compiler and the build
with all three changes, four to seven measured rounds after warmup.
The server uses less time but still has two higher peaks on large
files. All five API cases use less peak memory and fewer instructions.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 4.222 → 1.764 (−58.21%) | 46.14 → 45.89 (−0.54%) | 346.5 → 199.5 (−42.42%) |
| 400, large | 3.568 → 2.745 (−23.06%) | 48.52 → 66.67 (+37.42%) | 259.3 → 223.8 (−13.70%) |
| 2,000, large | 16.977 → 13.043 (−23.17%) | 49.38 → 70.98 (+43.75%) | 1180.6 → 1007.6 (−14.66%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.863 → 1.607 (−13.71%) | 21.31 → 17.86 (−16.20%) | 156.2 → 151.1 (−3.29%) |
| 80 × 600 | 1.654 → 1.601 (−3.18%) | 22.10 → 20.10 (−9.05%) | 117.8 → 115.7 (−1.83%) |
| 60 × 1,200 | 2.313 → 2.291 (−0.94%) | 24.42 → 23.84 (−2.37%) | 149.7 → 151.9 (+1.48%) |
| 120 × 250 with library | 47.819 → 2.748 (−94.25%) | 137.69 → 79.63 (−42.17%) | 3473.0 → 199.4 (−94.26%) |
| 2,500 × 100 | 13.367 → 11.092 (−17.02%) | 22.48 → 17.75 (−21.06%) | 1188.9 → 1086.4 (−8.62%) |

The AST generator was run against the pinned Go checkout. Normal, forced
lazy and fast compiler comparisons each covered 15,854 variants and
retained the same three, three and five known differences respectively.
All 262 poisoned regression checks passed. FourSlash passed 4,243 with
408 skips. Nine Rust suites passed 1,074 cases with four ignored.
The inferred project tests agreed with Go on the replayed diagnostics,
hovers, completions and API updates.

## Owning the cleanup queue

The allocator now keeps record initialization and destructor registration
in one module. A completed write produces a private token containing
the original allocation pointer and element count. Consuming that token
can register each element once. The queue entry owns both the address
and its matching destructor. Disposal consumes an entry before calling
the destructor so unwinding continues at the next one. As before, an
explicitly retained allocation can discard its registration.

A new case makes a clone panic halfway through a slice. The initialized
prefix drops once, the partially filled slice never enters the queue,
and both earlier and later registrations survive. Other cases exercise
cross-thread handoff, writing through interior cells, zero-sized elements
and panics during teardown. Copied strings also go through the existing
UTF-8 validator before publication. Packed string reads continue to rely
on their private constructor.

Core passed 250 default, 238 plain-pointer and 254 shared-graph cases.
Strict-provenance Miri passed 34 selected cases under each aliasing
model with and without poisoning on compressed pointers, and 33 with
each model on plain pointers. The source audit counts 23 allocator
sites, including the two manual thread traits on packed slices, and
60 platform and FFI sites. The queue still needs a raw drop operation.
The API that consumes the entry is safe Rust.

## Sharing embedded text in the project cache

A cached file or overlay now borrows the bundled library text when the
path and contents both match. A custom filesystem or editor can provide
other text at the same path. The parser borrows directly only after
checking pointer and length against the static buffer. This also works
with file handles supplied by callers. A nonembedded build and an edited
library still copy the supplied text into the graph.

Each applied text change already produces a buffer and a hash. Publishing
that overlay now updates its version and disk status with `Arc::make_mut`.
Older snapshots keep their previous data. Saving a document can retain
the line tables for its unchanged contents.

The comparison below used four to seven rounds after warmup. Both
binaries include the same experimental literal representation, and the
second also reuses the fingerprints of inherited layout members. The
ten-project command-line comparison for those builds had median changes
of −0.07% instructions, −0.05% peak RSS and +0.52% elapsed time.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 1.758 → 1.757 (−0.08%) | 49.66 → 45.80 (−7.77%) | 198.7 → 202.6 (+1.97%) |
| 400, large | 2.756 → 2.745 (−0.38%) | 74.08 → 67.23 (−9.24%) | 219.2 → 218.4 (−0.36%) |
| 2,000, large | 13.078 → 13.029 (−0.37%) | 78.40 → 71.84 (−8.36%) | 991.7 → 984.9 (−0.69%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.606 → 1.606 (−0.02%) | 17.77 → 17.69 (−0.44%) | 155.5 → 149.6 (−3.79%) |
| 80 × 600 | 1.604 → 1.604 (+0.03%) | 19.95 → 19.88 (−0.35%) | 114.0 → 114.7 (+0.60%) |
| 60 × 1,200 | 2.295 → 2.295 (−0.00%) | 23.69 → 23.59 (−0.40%) | 149.5 → 149.3 (−0.16%) |
| 120 × 250 with library | 2.751 → 2.739 (−0.43%) | 84.13 → 79.89 (−5.03%) | 203.7 → 198.5 (−2.56%) |
| 2,500 × 100 | 11.093 → 11.089 (−0.04%) | 17.67 → 17.56 (−0.62%) | 1091.8 → 1090.5 (−0.11%) |

For inferred projects the control also omitted the literal experiment,
so the following five-round comparison includes all three changes. Against
the earlier configured-only implementation, peak RSS for 320 API updates
was still 2.98% higher.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 1600 small | 3.304 → 3.301 (−0.09%) | 53.31 → 49.70 (−6.77%) | 369.5 → 357.9 (−3.15%) |
| 1200 large | 7.898 → 7.868 (−0.38%) | 82.23 → 71.70 (−12.81%) | 604.4 → 612.3 (+1.30%) |
| 1200 concurrent | 8.972 → 8.944 (−0.32%) | 91.45 → 84.64 (−7.45%) | 756.8 → 738.4 (−2.44%) |
| 300 completions | 6.051 → 6.049 (−0.03%) | 73.73 → 70.05 (−5.00%) | 529.5 → 534.7 (+0.99%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 320 × 125 | 5.208 → 5.183 (−0.48%) | 105.81 → 98.78 (−6.65%) | 378.2 → 372.5 (−1.51%) |

A second CLI trial of the smaller literal payload increased median
instructions by 0.23% and time by 0.22%. Peak RSS fell 0.21%. In
the first trial the corresponding changes were +0.25%, +0.32% and
−0.34%. Both would require a new Rust interface for fresh and regular
literals. Neither change to literal storage landed.

The new lease case holds the original text and an edited library
simultaneously. The overlay case checks both versions and their hashes.
The compiler comparison retained its three, three and five known
differences. Seven integration suites passed 807 cases with four ignored,
262 poisoned regression cases passed and FourSlash passed 4,243 with
408 skips.

## Reopening inferred projects between edits

A replacement graph can now reconstruct inferred projects from open
files and editor buffers. They have no configuration file. Restoring
buffers directly skips the usual open event, so the builder also collects
inferred roots when there was no configured project to change.
The replacement must preserve the project kind and handle, files,
resolutions and default projects. A failed comparison keeps the old
snapshot. Inferred projects with custom options or content mappers
still keep their original owner.

The dispatcher checks pressure without spending it, then locks the
snapshot and checks the background queue before rebuilding. In a
2,100-edit trace a busy queue prevented six of sixteen attempts. With
the new guard all seventeen replacements succeeded in each of the
configured and inferred traces. A rejected snapshot still consumes a
budget to bound repeated attempts.

The first comparison with the previous configured-only code used five
interleaved rounds of the standalone language server and API after warmup.
It includes the earlier checker and storage changes and precedes the
idle guard. Long inferred sessions traded time for lower peak memory.
The short API run peaked while the two graphs were live together.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 1600 small | 3.314 → 3.311 (−0.09%) | 53.52 → 53.41 (−0.20%) | 358.6 → 355.1 (−1.00%) |
| 1200 large | 6.694 → 7.904 (+18.07%) | 181.27 → 78.91 (−56.47%) | 511.7 → 594.2 (+16.12%) |
| 1200 concurrent | 7.825 → 8.963 (+14.54%) | 204.94 → 91.06 (−55.57%) | 644.6 → 714.3 (+10.81%) |
| 300 completions | 6.034 → 6.050 (+0.27%) | 73.45 → 73.92 (+0.64%) | 528.8 → 525.0 (−0.71%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 320 × 125 | 5.067 → 5.198 (+2.59%) | 96.00 → 105.61 (+10.01%) | 375.6 → 382.1 (+1.74%) |

A second comparison including the idle guard and an experimental
literal payload measured 78.44 MiB for 1,200 large edits and 93.95 MiB
for the concurrent case, down 56.78% and 54.29%. Time increased 13.80%
and 9.28%. The API peak was still up 10.39% at 105.75 MiB.

These are the configured workloads with the idle guard and inherited
positions against `9cb24ea7c20d`, using four to seven interleaved
release rounds. The time improvements in the editor still came with
higher resident memory.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 4.200 → 1.760 (−58.08%) | 46.34 → 49.61 (+7.05%) | 341.3 → 211.4 (−38.06%) |
| 400, large | 3.567 → 2.751 (−22.88%) | 48.47 → 73.50 (+51.64%) | 257.5 → 220.6 (−14.34%) |
| 2,000, large | 16.981 → 13.076 (−22.99%) | 49.79 → 78.71 (+58.09%) | 1176.1 → 999.4 (−15.02%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.868 → 1.608 (−13.92%) | 20.75 → 17.78 (−14.31%) | 168.1 → 159.0 (−5.44%) |
| 80 × 600 | 1.659 → 1.605 (−3.27%) | 22.38 → 20.05 (−10.41%) | 116.5 → 114.9 (−1.43%) |
| 60 × 1,200 | 2.317 → 2.295 (−0.96%) | 24.97 → 23.78 (−4.76%) | 147.9 → 148.4 (+0.35%) |
| 120 × 250 with library | 47.871 → 2.747 (−94.26%) | 134.88 → 84.22 (−37.56%) | 3371.5 → 201.0 (−94.04%) |
| 2,500 × 100 | 13.348 → 11.102 (−16.83%) | 22.29 → 17.70 (−20.61%) | 1189.7 → 1099.6 (−7.57%) |

The new integration case restores inferred roots with unsaved imports.
The pinned Go comparisons agreed for incremental diagnostics, hover,
completion and API updates. The six suites passed 741 cases with four
ignored. The 262 poisoned regression cases and 4,243 FourSlash cases
passed, with 408 FourSlash skips. Compiler and conformance runs retained
the same three, three and five known differences.

## Remembering only inherited member positions

A layout lists declared members before inherited ones. A single
count now identifies that prefix. Each inherited property uses one
four-byte word for the base index and cached slot. Indices that
do not fit the short form retain the full base index and use a name
lookup. The fast path still verifies symbol identity in the current
base layout before using the cached slot.

In a single-checker VS Code trace, 853,617 of 3,294,592 members
were declared locally. The old layout allocated 12.6 MiB for the
indices and 5.7 MiB for slot hints. The inherited suffix needs
9.3 MiB. The checker can reuse one temporary buffer while constructing
layouts. Published slices borrow that checker's graph.

The release comparison used two single-checker rounds for instructions
and four default-checker rounds for peak RSS and time after warmup.
Both builds included the inferred-project change. The new build
also checks for idle editor workers before requesting another graph.
The command-line workload uses neither editor path. All 320 outputs
and statuses matched across four builds. Median changes for these
two builds were −0.12% instructions, −0.29% RSS and +0.09% time.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.18 → 72.57 (−0.84%) | 2068.2 → 2059.3 (−0.43%) | 892.8 → 891.5 (−0.15%) |
| xstate-main | 5.51 → 5.50 (−0.14%) | 219.0 → 218.3 (−0.29%) | 122.8 → 122.9 (+0.11%) |
| webpack | 9.49 → 9.47 (−0.17%) | 406.1 → 405.6 (−0.12%) | 151.2 → 147.5 (−2.47%) |
| Compiler | 1.52 → 1.52 (+0.04%) | 73.1 → 73.1 (−0.01%) | 60.4 → 61.8 (+2.30%) |
| Compiler-Unions | 2.54 → 2.54 (−0.03%) | 78.2 → 78.0 (−0.29%) | 92.6 → 92.5 (−0.10%) |
| supabase-studio | 38.52 → 38.48 (−0.10%) | 1363.2 → 1361.3 (−0.14%) | 773.1 → 791.3 (+2.36%) |
| mikro-orm | 38.32 → 38.29 (−0.08%) | 1408.9 → 1399.1 (−0.69%) | 609.0 → 616.0 (+1.15%) |
| drizzle-orm | 5.52 → 5.52 (−0.01%) | 465.9 → 460.7 (−1.12%) | 156.6 → 153.7 (−1.84%) |
| date-fns | 4.24 → 4.24 (−0.15%) | 168.5 → 167.8 (−0.41%) | 129.5 → 130.3 (+0.61%) |
| sentry | 75.74 → 75.09 (−0.85%) | 1951.3 → 1947.2 (−0.21%) | 1154.5 → 1155.3 (+0.07%) |

Against the original `9cb24ea7c20d`, median instructions still rose
2.38% and time rose 4.39%. Median peak RSS fell 1.93%, with VS Code
still 9.86% higher. The pinned compiler comparison retained the three,
three and five known differences. The 262 poisoned regression cases,
4,243 FourSlash cases and 741 integration cases passed, with 408
FourSlash skips and four ignored integration cases.

## Borrowing names and literal values

A symbol table keeps a hash of its key next to the symbol. Changing
the symbol's name after insertion could leave the stored hash stale.
The symbol now borrows one immutable name. The two integration cases
that changed it use the same alias representation as the compiler.
This removes the Rust `Symbol::set_name` method. Union and intersection
property collection reads the name once and sizes its set from the first
nonempty constituent.

The literal payload in a compressed build shrank from 32 to 24 bytes.
A string or bigint borrows its text through a packed descriptor.
The shared fresh link stays in the checker overlay. The intern table
uses the lookup hash on a miss. Tokens and symbol names already in
the file graph need no extra copy. Temporary strings are still copied
on a miss. A compiler integration case checks signed bigints and
strings on both sides of the 65,535-byte boundary.

The following comparison includes the preceding storage step and
support for reopening inferred projects, which the command-line
workload does not invoke. Against `e6b7663a1` the median change
was −0.21% instructions, −0.41% peak RSS and +0.17% elapsed time.
Compared with just the storage step, eight of ten projects retired
fewer instructions, nine used less memory, and seven took less time.
All 320 outputs and statuses agreed. Against `9cb24ea7c20d` medians
were +2.47%, −0.78% and +4.29%. VS Code still used 10.15% more
memory and took 5.74% longer than that original.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.82 → 72.64 (−0.24%) | 2083.1 → 2069.3 (−0.67%) | 894.5 → 900.6 (+0.68%) |
| xstate-main | 5.51 → 5.50 (−0.32%) | 219.3 → 218.7 (−0.30%) | 122.2 → 122.4 (+0.15%) |
| webpack | 9.50 → 9.49 (−0.20%) | 408.8 → 406.5 (−0.57%) | 145.6 → 144.0 (−1.09%) |
| Compiler | 1.52 → 1.52 (−0.21%) | 73.8 → 73.2 (−0.79%) | 61.8 → 62.4 (+1.00%) |
| Compiler-Unions | 2.54 → 2.53 (−0.39%) | 78.7 → 78.2 (−0.63%) | 95.0 → 90.8 (−4.45%) |
| supabase-studio | 38.63 → 38.52 (−0.29%) | 1366.5 → 1365.4 (−0.08%) | 802.7 → 804.1 (+0.18%) |
| mikro-orm | 38.37 → 38.32 (−0.13%) | 1397.7 → 1409.0 (+0.81%) | 614.2 → 611.9 (−0.38%) |
| drizzle-orm | 5.51 → 5.51 (+0.01%) | 465.7 → 466.8 (+0.23%) | 158.7 → 159.1 (+0.27%) |
| date-fns | 4.25 → 4.25 (+0.01%) | 169.3 → 168.4 (−0.52%) | 129.5 → 131.1 (+1.23%) |
| sentry | 75.43 → 76.13 (+0.92%) | 1960.1 → 1954.1 (−0.31%) | 1151.3 → 1147.3 (−0.35%) |

The configured API comparison against `e6b7663a1` used four to
seven rounds per workload after warmup.

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.611 → 1.606 (−0.25%) | 17.61 → 17.70 (+0.53%) | 159.3 → 160.1 (+0.49%) |
| 80 × 600 | 1.607 → 1.605 (−0.14%) | 19.92 → 19.97 (+0.24%) | 115.8 → 114.5 (−1.18%) |
| 60 × 1,200 | 2.300 → 2.295 (−0.22%) | 23.66 → 23.70 (+0.20%) | 150.1 → 148.4 (−1.09%) |
| 120 × 250 with library | 2.758 → 2.755 (−0.13%) | 83.33 → 84.08 (+0.90%) | 200.3 → 197.8 (−1.21%) |
| 2,500 × 100 | 11.113 → 11.124 (+0.11%) | 17.50 → 17.60 (+0.58%) | 1084.1 → 1077.2 (−0.64%) |

Six integration suites passed 741 cases with four ignored. Both
shared-graph pointer modes passed the two fork tests and the new
literal case. The pinned compiler runs retained the same three,
three and five known differences, with 262 poisoned regression
passes and 4,243 FourSlash passes with 408 skips.

## Owning vectors and cloning checker slots

A graph now copies `Copy` elements through the standard library. For
other vectors the typed writer moves a boxed slice into the graph. The
writer registers that one owner for destruction. It no longer recreates
an initialized slice from an unchecked array of values or records
an erased element count for a deferred slice drop. Single values and
one-element batches still drop before larger batches.

One exception matters for the optional shared graph. A slot for a
lazy member must live inside the graph's address ranges so a checker
fork can find its own overlay. Putting all slots in a boxed slice failed
the fork isolation case. The writer now uses
[`write_clone_of_slice`](https://doc.rust-lang.org/std/primitive.slice.html#method.write_clone_of_slice)
to initialize these slots directly. It registers each slot with drop
glue using the allocation pointer. The input can be dropped immediately
and later writes through the cells are visible to their destructors.

The public `alloc_vec` helper and `RecordArena::alloc_vec_dropless`
now require `Copy`. The [porting rules](../docs/PORTING.md#memory-model-the-important-part)
describe the choices for other types. The source inventory fell from
87 to 86 sites. The remaining 26 allocator sites include the two
manual thread traits for packed slices. There are 60 platform and
library boundary sites.

The core integration suites passed 249 cases in the default build,
237 with plain pointers and 253 with the shared graph. Under strict
provenance, 32 selected cases passed in each combination of Stacked
or Tree Borrows with poisoning on or off. Another 51 passed with
plain pointers, with six ignored. The core also built in both modes
for WASI, WASI threads, Windows and Linux. The checked, forced lazy
and fast runs of 15,854 compiler cases each retained three, three
and five known differences. All 262 regression cases passed under
poisoning and publication checks. Six integration suites passed 739
cases with four ignored. FourSlash passed 4,243 and skipped 408.

The release comparison used the same Apple M3 Max, compiler, unstripped
release profile with full debug information and pinned inputs as the
preceding runs. Four versions ran in rotating order with one warmup per
version and mode, two single-checker samples for retired instructions
and four default-checker samples for peak RSS and elapsed time.
All 320 invocations agreed on exit status and diagnostics. Against
`e6b7663a1`, the storage change alone moved medians +0.11%, +0.09%
and +0.25% respectively. There is no speedup from this step alone.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.82 → 72.88 (+0.09%) | 2083.1 → 2085.6 (+0.12%) | 894.5 → 911.9 (+1.95%) |
| xstate-main | 5.51 → 5.53 (+0.24%) | 219.3 → 218.9 (−0.20%) | 122.2 → 122.3 (+0.06%) |
| webpack | 9.50 → 9.52 (+0.12%) | 408.8 → 407.2 (−0.40%) | 145.6 → 147.7 (+1.48%) |
| Compiler | 1.52 → 1.52 (−0.06%) | 73.8 → 73.9 (+0.21%) | 61.8 → 61.4 (−0.67%) |
| Compiler-Unions | 2.54 → 2.55 (+0.09%) | 78.7 → 79.0 (+0.38%) | 95.0 → 95.2 (+0.22%) |
| supabase-studio | 38.63 → 38.67 (+0.10%) | 1366.5 → 1367.3 (+0.06%) | 802.7 → 794.3 (−1.04%) |
| mikro-orm | 38.37 → 38.44 (+0.17%) | 1397.7 → 1392.5 (−0.37%) | 614.2 → 615.9 (+0.27%) |
| drizzle-orm | 5.51 → 5.53 (+0.25%) | 465.7 → 469.0 (+0.70%) | 158.7 → 160.6 (+1.19%) |
| date-fns | 4.25 → 4.25 (−0.12%) | 169.3 → 168.7 (−0.36%) | 129.5 → 131.7 (+1.68%) |
| sentry | 75.43 → 75.71 (+0.37%) | 1960.1 → 1966.6 (+0.33%) | 1151.3 → 1150.8 (−0.04%) |

## Coalescing editor auto-import requests

A burst of edits to one document could enqueue a succession of
background snapshot clones. The earlier control with suggestions
disabled reduced both allocation traffic and variance. The editor
now leaves one pending warmup on the session timer, with a weak
reference to the current snapshot. Each new request replaces it
and a callback already dispatched for an earlier deadline checks
the new deadline under the same lock.

The 20 ms delay applies to speculative work. Explicit completion
requests still prepare imports on demand. The test drain starts the
last queued request immediately. Closing the session cancels the
timer and any active job and prevents a late update from rearming it.

Against the pinned Go reference, diagnostic and hover responses
matched for 900 small edits, 900 large edits and 900 large edits
with concurrent requests. The disk-change comparison matched for
400 updates. Explicit completion and import edits also matched
while typing an exported identifier. The new integration case
drains a burst and checks that only the current snapshot remains
and that closing with pending work releases the final reference.

### Measurements

The previous release is `3689cbfc6`. These runs used the same
unstripped release settings, machine, interleaving and fixtures
as above. The editor trials had a warmup followed by five rounds
for the two shorter runs and four for the 2,000-edit run.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 2.889 → 1.768 (−38.79%) | 83.25 → 49.66 (−40.35%) | 210.4 → 195.4 (−7.14%) |
| 400, large | 2.795 → 2.762 (−1.20%) | 77.41 → 74.06 (−4.32%) | 219.9 → 219.1 (−0.40%) |
| 2,000, large | 13.167 → 13.121 (−0.35%) | 82.15 → 77.14 (−6.10%) | 1001.8 → 996.7 (−0.51%) |
| 8,000, large | 52.144 → 52.051 (−0.18%) | 86.95 → 80.67 (−7.22%) | 3942.9 → 3937.1 (−0.15%) |

The last row used five more interleaved pairs. With 19 pairs of
800 edits in the same binary, peak RSS ranged from 49.20 to
49.86 MiB with auto-import suggestions enabled and 49.22 to
49.77 MiB with them disabled. The previous range with suggestions
enabled on `753c567c0` was 51.33–117.19 MiB. This removes most of
that variance. In the 2,000-edit run, memory still exceeded the
49.67 MiB of `9cb24ea7c20d`. That compiler took 1,159.4 ms and
retired 16.98 billion instructions.

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.609 → 1.611 (+0.13%) | 17.64 → 17.63 (−0.09%) | 158.4 → 156.7 (−1.11%) |
| 80 × 600 | 1.607 → 1.607 (+0.00%) | 19.96 → 19.91 (−0.23%) | 119.5 → 117.7 (−1.57%) |
| 60 × 1,200 | 2.300 → 2.300 (−0.01%) | 23.70 → 23.66 (−0.20%) | 151.6 → 155.7 (+2.72%) |
| 120 × 250 with library | 2.718 → 2.750 (+1.19%) | 84.08 → 83.63 (−0.54%) | 202.5 → 196.7 (−2.91%) |
| 2,500 × 100 | 11.106 → 11.089 (−0.15%) | 17.54 → 17.52 (−0.13%) | 1100.3 → 1095.0 (−0.48%) |

Each of the 320 CLI runs matched its control on output and exit
status. The ten-project comparison used two single-checker runs
and four default-checker runs after warmup. Changes for this
editor-only patch on compiler workloads were +0.01% instructions,
−0.08% peak RSS and +0.40% time at the median. Against
`9cb24ea7c20d` the respective medians were +2.69%, −0.68% and
+7.08%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.92 → 72.95 (+0.04%) | 2088.2 → 2086.3 (−0.09%) | 958.1 → 971.8 (+1.43%) |
| xstate-main | 5.52 → 5.52 (+0.10%) | 218.7 → 219.5 (+0.38%) | 119.8 → 121.4 (+1.33%) |
| webpack | 9.51 → 9.51 (−0.02%) | 409.5 → 407.2 (−0.55%) | 145.6 → 154.4 (+6.02%) |
| Compiler | 1.52 → 1.52 (−0.02%) | 73.8 → 73.9 (+0.18%) | 62.7 → 63.0 (+0.48%) |
| Compiler-Unions | 2.54 → 2.54 (+0.11%) | 78.9 → 78.7 (−0.31%) | 91.8 → 89.9 (−2.04%) |
| supabase-studio | 38.63 → 39.16 (+1.38%) | 1366.1 → 1365.2 (−0.07%) | 794.9 → 797.4 (+0.32%) |
| mikro-orm | 38.40 → 38.39 (−0.03%) | 1403.9 → 1389.5 (−1.02%) | 611.0 → 626.6 (+2.55%) |
| drizzle-orm | 5.56 → 5.57 (+0.11%) | 455.0 → 462.5 (+1.64%) | 155.7 → 156.0 (+0.21%) |
| date-fns | 4.25 → 4.24 (−0.17%) | 168.7 → 168.3 (−0.21%) | 127.1 → 125.5 (−1.32%) |
| sentry | 76.63 → 75.49 (−1.48%) | 1961.1 → 1960.8 (−0.02%) | 1170.4 → 1153.5 (−1.44%) |

Six integration suites passed 739 cases with four ignored.
FourSlash passed 4,243 and skipped 408. All 262 poisoned
regressions passed. The three 15,854-case compiler runs retained
the existing three, three and five known differences.

## Reusing checker storage while combining and ordering members

Intersection member resolution now appends signatures and index
information to the result vectors in place. It borrows construct
signatures unless it has to construct mixin signatures. This avoids
copying the entire accumulated prefix for each append. The identity
checks, merge order and handling of duplicate indices are unchanged.

The stable sort still uses the order in `compare_symbols_worker`.
In particular, it can assign IDs during comparisons. The earlier
[sort experiment](perf-round2-followups.md) changed the algorithm.
This change keeps it and shrinks the keys from 40 to 16 bytes with
compressed handles on arm64. It reads names only for ties, uses an
unreachable file index for symbols without declarations and retains
space for at most 1,024 keys per checker. An unindexed declaration
still takes the Go comparison path.

### Measurements

Two single-checker runs per build in opposite order with
`MIMALLOC_SHOW_STATS=1` gave the following approximate cumulative
allocation volumes. They sum the allocator's rounded size classes.
The middle column isolates the member merge. The right column includes
both changes. These figures measure allocation traffic over a process
lifetime. The reductions in peak memory were much smaller.

| Project | `753c567c0`, MiB | In-place merge, MiB | Both, MiB |
| --- | ---: | ---: | ---: |
| sentry | 1,792.6 / 1,782.7 | 1,759.6 / 1,767.4 | 1,618.6 / 1,611.8 |
| vscode | 1,096.5 / 1,066.9 | 1,105.6 / 1,070.7 | 1,043.6 / 1,025.2 |

On the same M3 Max, with unstripped release builds and full symbols,
all 480 compiler invocations matched their controls on output and
exit status. Medians after warmup use two single-checker runs for
instructions and eight default-checker runs for peak RSS and time.
The median changes across these ten projects were −0.13%, −0.05%
and −0.21%, respectively. The left side is `753c567c0`.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.93 → 73.39 (+0.63%) | 2084.3 → 2083.1 (−0.06%) | 899.6 → 912.3 (+1.41%) |
| xstate-main | 5.52 → 5.51 (−0.20%) | 218.7 → 219.2 (+0.24%) | 122.0 → 121.6 (−0.34%) |
| webpack | 9.52 → 9.52 (+0.01%) | 409.1 → 409.3 (+0.04%) | 145.4 → 146.6 (+0.80%) |
| Compiler | 1.52 → 1.52 (−0.06%) | 74.1 → 73.8 (−0.39%) | 63.5 → 63.4 (−0.07%) |
| Compiler-Unions | 2.54 → 2.54 (−0.05%) | 79.1 → 79.0 (−0.17%) | 92.8 → 91.4 (−1.50%) |
| supabase-studio | 38.71 → 39.13 (+1.08%) | 1368.3 → 1367.6 (−0.05%) | 799.4 → 800.1 (+0.09%) |
| mikro-orm | 38.63 → 38.56 (−0.19%) | 1408.0 → 1407.9 (−0.01%) | 615.6 → 611.1 (−0.73%) |
| drizzle-orm | 5.53 → 5.51 (−0.19%) | 456.4 → 456.2 (−0.05%) | 158.3 → 156.5 (−1.13%) |
| date-fns | 4.27 → 4.25 (−0.41%) | 169.5 → 169.0 (−0.28%) | 130.7 → 131.5 (+0.60%) |
| sentry | 76.30 → 76.05 (−0.32%) | 1962.5 → 1965.2 (+0.13%) | 1179.5 → 1155.2 (−2.06%) |

A second comparison on three projects used three single-checker and
six default-checker runs. Sentry retired fewer instructions and ran
faster in both comparisons. VS Code and webpack ran slower in both.
All 99 invocations matched.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.95 → 72.84 (−1.50%) | 2082.4 → 2083.4 (+0.05%) | 903.0 → 918.9 (+1.76%) |
| webpack | 9.73 → 9.70 (−0.24%) | 408.3 → 408.5 (+0.07%) | 149.7 → 154.4 (+3.14%) |
| sentry | 75.64 → 75.48 (−0.21%) | 1963.0 → 1964.4 (+0.07%) | 1187.7 → 1179.9 (−0.65%) |

The editor and API workloads below used the same configurations as
the timer comparison. Editor results still vary with auto-import
work. In 11 further pairs the 2,500-edit API workload took 1,084.6
and 1,097.8 ms (+1.22%), retired 11.124 and 11.121 billion
instructions (−0.02%) and peaked at 17.56 and 17.55 MiB (−0.09%).

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 3.280 → 3.392 (+3.39%) | 93.50 → 97.39 (+4.16%) | 220.2 → 232.6 (+5.64%) |
| 400, large | 2.787 → 2.779 (−0.30%) | 77.00 → 76.11 (−1.16%) | 218.7 → 217.7 (−0.47%) |
| 2,000, large | 13.127 → 13.138 (+0.09%) | 80.45 → 81.61 (+1.45%) | 996.0 → 981.4 (−1.46%) |

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.609 → 1.609 (+0.04%) | 17.66 → 17.66 (+0.00%) | 159.0 → 160.7 (+1.12%) |
| 80 × 600 | 1.608 → 1.608 (−0.01%) | 19.95 → 19.97 (+0.08%) | 115.1 → 117.4 (+1.98%) |
| 60 × 1,200 | 2.300 → 2.300 (+0.00%) | 23.72 → 23.70 (−0.07%) | 152.9 → 153.5 (+0.36%) |
| 120 × 250 with library | 2.751 → 2.759 (+0.29%) | 83.77 → 83.83 (+0.07%) | 200.0 → 197.8 (−1.12%) |
| 2,500 × 100 | 11.107 → 11.101 (−0.05%) | 17.55 → 17.55 (+0.00%) | 1077.6 → 1139.6 (+5.76%) |

Both stages passed 738 integration cases with four ignored, 4,243
FourSlash cases with 408 skipped and 262 poisoned regressions.
The three compiler runs per stage each covered 15,854 variants with
the existing three, three and five known differences.

## Keeping one deadline per timer

The editor repeatedly stops and restarts its session timers. The old
priority queue kept each superseded deadline until its original time
arrived. A reset could therefore retain another heap entry for every
edit, even with just one live callback. This workload was absent from
the [data structure review](data-structure-review.md).

An ordered set of deadline and timer ID pairs provides priority order
and removal by key. Under one lock, reset replaces the previous entry,
stop removes it and expiry takes its callback out of the pending map.
Dispatch runs after unlocking. A callback already taken for dispatch
can still run after a reset, just as in Go.

An integration case resets two timers 1,024 times each and checks stop,
expiry and restart. Six integration suites passed 738 cases with four
ignored. Against the pinned reference, FourSlash passed 4,243 and
skipped 408. Each run of 15,854 compiler variants retained the existing
three, three and five known differences across the three modes. All 262 runs with poisoned
regions passed.

### Measurements

The left side is `527fd927f`. The same M3 Max ran four interleaved
release builds with full debug symbols and stripping disabled. The
editor and API workloads use the fixtures described below. Medians
exclude a warmup. The short and long editor workloads had five and
four timed runs respectively. The additional 8,000-edit run used
three timed rounds across the timer and allocator builds and their
immediate predecessor.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 2.132 → 2.040 (−4.33%) | 62.45 → 59.53 (−4.68%) | 201.2 → 200.2 (−0.47%) |
| 400, large | 2.782 → 2.776 (−0.23%) | 77.45 → 76.09 (−1.76%) | 222.3 → 220.4 (−0.85%) |
| 2,000, large | 12.122 → 13.142 (+8.41%) | 178.01 → 82.48 (−53.67%) | 1028.2 → 1002.1 (−2.54%) |
| 8,000, large | 52.123 → 52.140 (+0.03%) | 82.66 → 85.06 (+2.91%) | 3969.1 → 3935.5 (−0.85%) |

The 2,000-edit result is especially variable. Two of the four
previous runs reached 272.47 and 273.39 MiB and retired fewer instructions.
The other two used about 83 MiB. In the longer run the three
previous measurements were 82.34–83.22 MiB, and the new ones were
81.66–86.23 MiB. These runs do not establish a consistent RSS saving.
The bound on pending deadlines follows from removing the old key
under the same lock as the insertion.

A separate control kept the same release binary and ran 19 pairs
of 800 small edits. With auto-import suggestions enabled, RSS ranged
from 51.33 to 117.19 MiB. Turning them off in the test client gave
49.63 to 49.84 MiB. The diagnostic and hover responses matched.
This implicates background work in the variance. The shipped editor
preferences are unchanged.

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.608 → 1.610 (+0.15%) | 17.73 → 17.67 (−0.35%) | 157.6 → 157.2 (−0.25%) |
| 80 × 600 | 1.608 → 1.609 (+0.06%) | 20.01 → 19.97 (−0.20%) | 113.3 → 113.1 (−0.25%) |
| 60 × 1,200 | 2.300 → 2.300 (−0.00%) | 23.70 → 23.70 (+0.00%) | 147.2 → 148.1 (+0.58%) |
| 120 × 250 with library | 2.750 → 2.757 (+0.26%) | 85.03 → 83.64 (−1.64%) | 199.5 → 199.6 (+0.03%) |
| 2,500 × 100 | 11.124 → 11.095 (−0.26%) | 17.89 → 17.56 (−1.83%) | 1078.8 → 1081.3 (+0.24%) |

The command-line screen used two timed single-checker runs for retired
instructions and four default-checker runs for peak RSS and elapsed
time per project. All 320 invocations matched their controls for output
and exit status. At the median, instructions fell 0.01%, RSS fell
0.19% and time fell 0.06%. Against `9cb24ea7c20d`, those figures were
+2.59%, −1.13% and +5.46%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.94 → 72.94 (−0.00%) | 2086.2 → 2081.0 (−0.25%) | 961.2 → 929.6 (−3.29%) |
| xstate-main | 5.52 → 5.52 (−0.07%) | 219.0 → 218.7 (−0.12%) | 122.0 → 122.9 (+0.75%) |
| webpack | 9.52 → 9.52 (−0.02%) | 409.9 → 410.2 (+0.07%) | 148.0 → 146.2 (−1.23%) |
| Compiler | 1.53 → 1.52 (−0.30%) | 74.2 → 73.9 (−0.40%) | 60.9 → 62.8 (+3.17%) |
| Compiler-Unions | 2.54 → 2.55 (+0.08%) | 79.2 → 79.2 (−0.04%) | 93.3 → 93.0 (−0.34%) |
| supabase-studio | 38.72 → 38.72 (−0.00%) | 1366.1 → 1373.6 (+0.55%) | 806.7 → 813.0 (+0.78%) |
| mikro-orm | 38.47 → 38.47 (−0.00%) | 1405.3 → 1395.0 (−0.73%) | 620.7 → 627.7 (+1.12%) |
| drizzle-orm | 5.53 → 5.52 (−0.10%) | 463.3 → 461.2 (−0.46%) | 160.7 → 159.5 (−0.74%) |
| date-fns | 4.24 → 4.25 (+0.29%) | 169.7 → 169.0 (−0.40%) | 127.9 → 126.4 (−1.20%) |
| sentry | 75.67 → 75.54 (−0.17%) | 1968.2 → 1968.5 (+0.02%) | 1180.2 → 1182.8 (+0.22%) |

## Allocating checker directories near the first used ID

Node and symbol IDs increase across programs. Previously the groups of
128 values saved space within a checker, but the directory still
allocated every pointer between zero and the latest ID. A long session
was paying for all its earlier checkers with each new one.
In a 2,400-edit profile the 51 sampled allocations over 80 KiB all came
from value-symbol, type-node or signature link directories.

The directory now begins at a multiple of 16 groups near the first ID.
It can extend at either end. A lookup below the start wraps to an
out-of-bounds index and returns no value. The store keeps global group
numbers in existing links and preserves the origin in a fork.
Small inline values use the same scheme for their 1,024-ID blocks.
This retains the dense groups measured in
[the earlier comparison](perf-round2-followups.md) and avoids a second
page lookup. IDs very far apart in one checker can still span a large
directory.

In the optimized dev build, mimalloc reported 156.0 GiB of cumulative
allocation over 25,000 edits before and 10.6 GiB after. The large
allocation bin went from 143.0 GiB to 113.8 MiB. Process peak RSS in
those runs was 118.9 and 108.7 MiB. Those totals measure allocator
traffic separately from peak residency.

The late-ID integration case now checks the covered range. Another
case grows one store left and its fork right near the top of the 31-bit
ID space, then rechecks the old values. Six integration suites passed
737 cases with four ignored. The core, FourSlash, conformance and
poisoning runs had the same results as the editor change below.

### Effect in release builds

The measurements below isolate the directory change in the same
four-build comparison described under editor requests. The small
editor case again had high variance. The ranges of peak RSS overlapped.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 3.242 → 2.187 (−32.54%) | 91.66 → 60.25 (−34.27%) | 217.4 → 203.3 (−6.49%) |
| 400, large | 2.802 → 2.793 (−0.29%) | 76.95 → 77.13 (+0.22%) | 216.3 → 214.5 (−0.82%) |
| 2,000, large | 13.521 → 13.140 (−2.82%) | 86.16 → 81.51 (−5.40%) | 998.8 → 992.6 (−0.62%) |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.29 → 72.91 (−0.52%) | 2083.6 → 2084.9 (+0.06%) | 900.9 → 906.2 (+0.59%) |
| xstate-main | 5.51 → 5.52 (+0.29%) | 218.3 → 219.1 (+0.40%) | 121.9 → 121.5 (−0.33%) |
| webpack | 9.50 → 9.52 (+0.23%) | 405.8 → 408.8 (+0.74%) | 148.2 → 150.8 (+1.71%) |
| Compiler | 1.52 → 1.52 (+0.12%) | 74.0 → 74.0 (−0.01%) | 63.4 → 61.4 (−3.17%) |
| Compiler-Unions | 2.54 → 2.54 (+0.14%) | 79.0 → 78.7 (−0.45%) | 93.4 → 93.5 (+0.17%) |
| supabase-studio | 38.69 → 38.71 (+0.07%) | 1369.2 → 1365.1 (−0.30%) | 797.4 → 781.1 (−2.05%) |
| mikro-orm | 38.39 → 38.46 (+0.17%) | 1407.6 → 1400.9 (−0.48%) | 617.2 → 615.6 (−0.26%) |
| drizzle-orm | 5.51 → 5.52 (+0.12%) | 456.7 → 457.7 (+0.23%) | 157.3 → 158.4 (+0.69%) |
| date-fns | 4.25 → 4.25 (+0.03%) | 168.4 → 169.0 (+0.34%) | 132.6 → 130.5 (−1.56%) |
| sentry | 75.57 → 75.64 (+0.10%) | 1966.9 → 1967.9 (+0.05%) | 1180.2 → 1154.2 (−2.21%) |

At the median this cost 0.12% more instructions and 0.06% more peak
RSS on the command-line screen. Time fell 0.29%. Against
`9cb24ea7c20d` the medians were +2.67%, −1.06% and +4.97%.

The directory change also reduced peak RSS on all five configured
project API runs. Against the original compiler, the 60-edit case
still took 2.27% longer (151.6 to 155.1 ms).

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.611 → 1.609 (−0.14%) | 17.97 → 17.73 (−1.30%) | 149.3 → 145.6 (−2.48%) |
| 80 × 600 | 1.604 → 1.607 (+0.19%) | 20.48 → 20.00 (−2.36%) | 117.5 → 115.9 (−1.36%) |
| 60 × 1,200 | 2.294 → 2.300 (+0.26%) | 24.27 → 23.70 (−2.32%) | 155.9 → 155.1 (−0.56%) |
| 120 × 250 with library | 2.748 → 2.749 (+0.02%) | 85.22 → 84.45 (−0.90%) | 201.0 → 197.5 (−1.73%) |
| 2,500 × 100 | 11.395 → 11.128 (−2.34%) | 20.23 → 17.89 (−11.58%) | 1075.7 → 1064.8 (−1.01%) |

## Releasing syntax between editor requests

The standalone language server keeps its connection, input queue and
watcher outside the project graph. A new owner holds its configuration,
program, parse cache and server together. The dispatcher checks for
discarded syntax before a change, when all earlier requests have
finished. It can switch owners, join the old workers and pass the same
unprocessed message into the new graph. Only owned messages and client
state cross that boundary. Embedded servers keep their caller's owner.

A replacement reads the snapshot's cached inputs, including all current
overlays. Its projects, sources, resolutions, default projects and
config lookups must match. It inherits the watcher registrations and
outstanding retries. The dispatcher serializes local watcher delivery
with the switch and queues events between graphs. Pending work,
active API sessions, inferred projects, project references, external
code, telemetry and unsupported snapshots keep the original owner.
This leaves retention possible in those sessions. A check consumes
its budget of discarded nodes even if it fails. The budget is two
thirds of the current weighted live node count, with a floor of 12,288.

Request threads can accept another job within one graph. A blocked pool
can still start another worker. Cancelling a request now sends a
callback ID directly to the graph's dispatcher. Owned callbacks can
re-enter their checker, so those still run on another thread.

Two integration cases exercise watcher retries across a switch and
closing one of two unsaved buffers. The cancellation cases passed under
Miri with strict provenance and both aliasing models. Core passed
246 default, 250 shared-graph and 234 plain cases. Six integration
suites passed 736 with four ignored. Against the pinned reference,
4,243 FourSlash cases passed and 408 skipped. The three runs of 15,854
variants retained the same three, three and five known differences.
All 262 regression runs passed with poisoning and publication checks.
The standalone server matched Go on small and larger buffers, watched
file changes and a two-buffer run with up to 30 concurrent hovers.

### Editor and compiler measurements

I rotated four release builds with symbols and no stripping on the
same M3 Max. Each edit changed a type-annotated value between a number
and a string. Each version had a diagnostics request and a hover.
The larger file also had 125 functions. I compared whole replies.
The table shows medians after a warmup, with five measurements of the
shorter runs and four of the longest. The left column of each pair
is the previous commit, `d8c14e205`.

| Edits, file | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 800, small | 2.416 → 3.242 (+34.18%) | 53.39 → 91.66 (+71.67%) | 250.2 → 217.4 (−13.12%) |
| 400, large | 2.676 → 2.802 (+4.71%) | 92.19 → 76.95 (−16.53%) | 214.8 → 216.3 (+0.70%) |
| 2,000, large | 12.748 → 13.521 (+6.06%) | 273.23 → 86.16 (−68.46%) | 965.4 → 998.8 (+3.47%) |

The small file's peaks varied widely across runs (51–134 MiB before,
66–118 MiB after). The larger file consistently used less memory at
the cost of extra work rebuilding the program. For the longest run the
original compiler (`9cb24ea7c20d`) used 16.983 billion instructions,
49.31 MiB and 1,160.1 ms. The gap in peak memory remains.

The same four builds ran ten public command-line projects with a
warmup per mode, two single-checker instruction measurements and four
default-checker memory and elapsed time measurements. Output and exit
status matched across 320 invocations. The median project changed
+0.02% in instructions, −0.04% in RSS and −0.09% in time.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.41 → 73.29 (−0.16%) | 2082.8 → 2083.6 (+0.04%) | 917.6 → 900.9 (−1.82%) |
| xstate-main | 5.51 → 5.51 (+0.01%) | 219.1 → 218.3 (−0.39%) | 121.3 → 121.9 (+0.55%) |
| webpack | 9.50 → 9.50 (+0.04%) | 408.2 → 405.8 (−0.57%) | 146.6 → 148.2 (+1.11%) |
| Compiler | 1.52 → 1.52 (−0.03%) | 73.8 → 74.0 (+0.22%) | 62.9 → 63.4 (+0.87%) |
| Compiler-Unions | 2.54 → 2.54 (−0.10%) | 79.0 → 79.0 (+0.07%) | 92.7 → 93.4 (+0.66%) |
| supabase-studio | 38.64 → 38.69 (+0.12%) | 1370.8 → 1369.2 (−0.11%) | 803.0 → 797.4 (−0.69%) |
| mikro-orm | 38.38 → 38.39 (+0.03%) | 1393.7 → 1407.6 (+1.00%) | 617.1 → 617.2 (+0.02%) |
| drizzle-orm | 5.51 → 5.51 (+0.07%) | 470.1 → 456.7 (−2.87%) | 159.5 → 157.3 (−1.41%) |
| date-fns | 4.25 → 4.25 (+0.02%) | 169.3 → 168.4 (−0.50%) | 132.9 → 132.6 (−0.21%) |
| sentry | 75.56 → 75.57 (+0.00%) | 1965.5 → 1966.9 (+0.07%) | 1194.9 → 1180.2 (−1.23%) |

Relative to the original compiler, the corresponding medians were
+2.79%, −1.00% and +5.40%. Every project in this screen took longer.

The configured project API ran the same synthetic edit workloads
described under API edit measurements below. I used one warmup and
seven, six, seven, five and four measured runs, respectively.

| Edits × functions | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| 300 × 125 | 1.610 → 1.611 (+0.06%) | 17.92 → 17.97 (+0.26%) | 147.9 → 149.3 (+0.97%) |
| 80 × 600 | 1.604 → 1.604 (+0.01%) | 20.42 → 20.48 (+0.31%) | 116.7 → 117.5 (+0.72%) |
| 60 × 1,200 | 2.294 → 2.294 (+0.03%) | 24.20 → 24.27 (+0.26%) | 152.7 → 155.9 (+2.14%) |
| 120 × 250 with library | 2.740 → 2.748 (+0.31%) | 85.05 → 85.22 (+0.20%) | 200.7 → 201.0 (+0.14%) |
| 2,500 × 100 | 11.403 → 11.395 (−0.07%) | 20.19 → 20.23 (+0.23%) | 1100.8 → 1075.7 (−2.29%) |

## Initializing records and retaining mapping provenance

The allocator now obtains an exclusive slice of `MaybeUninit<T>` for
one record, a copied slice or a moved vector. The writers use `write`
and `write_copy_of_slice`. Moving a vector leaves its buffer and unwinding
to the standard iterator. Its writer borrows the initialized slice only
after filling every slot. Zero-sized records with destructors still have
distinct addresses. The destructor list keeps the original allocation
pointer so an interior write through a later borrow cannot invalidate
the pointer used for destruction.

A compressed handle still uses four bytes. The allocator publishes the
mapping pointer once while holding the allocation lock. A caller that
has a typed handle or a live record must already be ordered after that
write. Such a reader can read the immutable slot directly. Arbitrary
calls to the public base accessor use an acquire load. See the Rust
[atomic access rules](https://doc.rust-lang.org/std/sync/atomic/index.html)
for mixed reads and [strict provenance](https://doc.rust-lang.org/std/ptr/index.html#strict-provenance)
for changing the address of the original pointer. Record access starts
at the header address within the mapping and adds the checked payload
offset. Plain builds use the pointer registered for the containing slab.

[Miri](https://github.com/rust-lang/miri) can now execute compressed
reads with strict provenance. Under the interpreter a 64 MiB allocation
aligned to 2 MiB takes the place of the 32 GiB OS reservation. This checks
the handle and record paths, including publication across threads. It
cannot check fixed-address placement, page protections or physical
reclamation. CI runs the compressed tests under both Stacked Borrows
and Tree Borrows. All 25 selected cases passed with each model, also
when poisoning released memory. The plain run passed 72 cases and
ignored six. The native core suites passed 244 default, 248 shared
graph and 232 plain pointer cases. The unsafe inventory went from 88
sites to 87, with two manual thread-safety implementations remaining.

### Compiler measurements

I compared the previous API commit (`a78eb6a21`) and the new
allocator on the same M3 Max using release builds with full debug
symbols and no stripping. Each of ten public projects had a warmup in
each mode, two single-checker runs for instructions and four default
runs for memory and elapsed time. The order rotated across four builds
including `9cb24ea7c20d` and the build before the API change. All 320
invocations agreed on output and exit status within each project and
mode. The table compares medians.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.68 → 72.71 (+0.04%) | 2087.3 → 2082.2 (−0.25%) | 904.1 → 907.3 (+0.35%) |
| xstate-main | 5.64 → 5.52 (−2.06%) | 218.9 → 219.0 (+0.07%) | 123.3 → 122.9 (−0.31%) |
| webpack | 9.52 → 9.49 (−0.35%) | 407.2 → 408.1 (+0.23%) | 150.8 → 150.2 (−0.35%) |
| Compiler | 1.50 → 1.52 (+0.89%) | 74.0 → 73.7 (−0.32%) | 61.4 → 62.0 (+0.99%) |
| Compiler-Unions | 2.52 → 2.54 (+0.58%) | 79.0 → 78.8 (−0.26%) | 91.8 → 90.1 (−1.81%) |
| supabase-studio | 39.18 → 38.61 (−1.46%) | 1369.0 → 1364.8 (−0.31%) | 808.7 → 798.2 (−1.29%) |
| mikro-orm | 38.75 → 38.39 (−0.92%) | 1391.3 → 1383.2 (−0.58%) | 617.4 → 601.0 (−2.65%) |
| drizzle-orm | 5.54 → 5.51 (−0.55%) | 468.6 → 459.4 (−1.98%) | 158.5 → 159.3 (+0.46%) |
| date-fns | 4.26 → 4.25 (−0.14%) | 169.6 → 170.2 (+0.31%) | 132.3 → 127.1 (−3.95%) |
| sentry | 76.55 → 75.50 (−1.38%) | 1970.1 → 1965.6 (−0.23%) | 1154.8 → 1160.6 (+0.51%) |

The allocator reduced median instructions by 0.45% and peak RSS by
0.25% relative to the API commit. Both fell on seven projects. Elapsed
time fell on six with a median change of −0.33%. The largest increases
were 0.89% for instructions and 0.99% for elapsed time on Compiler,
and 0.31% for memory on date-fns.

These improvements do not close the gap to the pre-migration compiler.
Relative to `9cb24ea7c20d`, median peak RSS fell 0.86%, instructions
increased 3.09% and elapsed time increased 5.69%. In this comparison
all ten elapsed medians rose. VS Code used 10.77% more memory.

I also repeated the five API edit workloads below. Relative to the API
commit, all five used slightly more instructions (+0.18% to +0.64%).
Peak memory was within 32 KiB except for the library case, which used
0.36 MiB less. The 2,500-edit and library cases took less time. The
other three took between 0.7 and 2.1 ms more. The 1,200-function case
again ran slightly slower than the original (150.3 versus 147.9 ms)
and this time peaked at 24.47 versus 24.45 MiB.

## Retiring syntax during configured project edits

Every new version can allocate nodes and binder records in the same file
graph. Dropping a parse-cache entry releases its file identity but cannot
reclaim the storage of a live borrow. The graph can keep growing even when
clients release every previous snapshot. With 2,500 edits of a 100-function module
and no libraries this reached roughly 284 MiB.

A standalone API connection now counts the nodes in live and evicted
entries by graph. The registry for file identities still covers the
whole connection. Before applying an update the session compares released
nodes to twice the live count, with a floor of 12,288 nodes. On reaching
that threshold the update can publish the snapshot in a new graph.
Only one concurrent update spends that budget. A failed attempt also
resets the counter to avoid trying on every edit.

Declaration files count twice to account for the cost of rebinding and
checking libraries. New file graphs use dedicated slabs so the last
request can return them independently of an active thread's slab.

For a notification about one cached root of a configured project, the
session first applies the change to the filesystem cache. It can build
the new program directly in its next owner. If the new import graph
requires more inputs the ordinary update continues from the same file
contents and snapshot ID. For other changes the ordinary update runs
first and the new owner can reopen its result.

The replacement program reads only cached inputs. An unreported change
on disk must stay invisible. The new graph must match the configuration,
projects, file versions, source metadata and module and type directive
resolutions.
It keeps the snapshot and project handles and the already updated
auto-import registry. The host then freezes against the original file
system, so later notifications can read the disk again. Other branches,
leased files and active requests retain their own graphs. The old owner
can drop when its last user finishes.

A request filesystem, project references, content mappers,
symlinked resolutions, custom resolvers and other unsupported states
keep their original graphs. The eviction counter is a heuristic for
eligible updates. There is no hard limit on memory with many active
branches or long-lived leases. A loader round, binding pass or per-file
diagnostic pass with fewer than four files in a workload-sized project
pool avoids scheduling a parallel job.

Four integration cases cross the replacement threshold. One checks a
module and a type dependency from packages, an active source lease,
unchanged versions despite an unreported edit, auto-import readiness,
and the later notified edit. The second covers open files with both
explicit and implicit projects. The third checks that project references
keep their original graph. The fourth adds and removes an import outside
the cached files while an older snapshot remains live. A comparison
with the pinned Go server checked 220 input and option combinations,
two 100-edit sequences and a 58-edit dependency sequence.

### API edit measurements

I used the asynchronous server on the same Apple M3 Max and built all
binaries in release mode with debug symbols and no stripping. Edits
replace every function in one of two modules, alternating between a
clean check and TS2322. Each edit releases the previous snapshot.
The client also checks the penultimate version after the last change.
The table shows medians for whole sessions, including startup and
shutdown, with one warmup and rotating run order. All changed-file
lists and diagnostic results agreed.

Original is `9cb24ea7c20d`. Before is the standalone API at
`ec92a7ec6` with independent snapshot histories and library reuse.
The intervening plain pointer change is absent from this compressed
build. First builds the changed file in both graphs. Direct can apply
the notification and build the file just once.

| Workload | Build | Peak RSS, MiB | Instructions, billions | Time, ms |
| --- | --- | ---: | ---: | ---: |

| 300 × 125 functions, no libraries, 7 runs | Original | 20.77 | 1.866 | 161.8 |
|  | Before | 63.61 | 1.893 | 168.2 |
|  | First | 18.20 | 1.661 | 155.6 |
|  | Direct | 17.91 | 1.605 | 156.4 |
| 80 × 600 functions, no libraries, 6 runs | Original | 22.21 | 1.660 | 118.1 |
|  | Before | 73.12 | 1.679 | 124.3 |
|  | First | 22.41 | 1.680 | 121.1 |
|  | Direct | 20.42 | 1.602 | 117.3 |
| 120 × 250 functions, with libraries, 5 runs | Original | 134.77 | 47.859 | 3512.1 |
|  | Before | 90.34 | 2.752 | 202.0 |
|  | First | 85.44 | 2.771 | 205.7 |
|  | Direct | 85.11 | 2.761 | 204.0 |
| 2,500 × 100 functions, no libraries, 4 runs | Original | 22.50 | 13.398 | 1275.7 |
|  | Before | 284.64 | 13.799 | 1293.6 |
|  | First | 20.33 | 11.735 | 1207.0 |
|  | Direct | 20.16 | 11.424 | 1183.1 |
| 60 × 1,200 functions, no libraries, 6 runs | Original | 24.93 | 2.318 | 149.6 |
|  | Before | 98.46 | 2.348 | 159.3 |
|  | First | 28.00 | 2.412 | 156.1 |
|  | Direct | 24.20 | 2.284 | 150.8 |

Compared with Before, Direct reduced peak memory on all five workloads.
The largest reduction was from 284.64 to 20.16 MiB over 2,500 updates.
The library case used 0.34% more instructions and 0.96% more time than
Before. Library reuse accounts for most of its improvement over Original.
Direct used fewer instructions and less peak memory than Original in
every case. On the largest individual file it took 1.3 ms longer
(+0.85%). The two timing ranges overlapped.

## Plain record lookup without locking every read

A record header borrows the front of a larger allocation. Pointer
[provenance](https://doc.rust-lang.org/std/ptr/index.html#provenance)
can narrow when borrowing a field. The plain-pointer implementation
therefore keeps the original pointer to each live slab. Looking up that
pointer under a read lock for every AST, symbol and type payload
serialized much of a parallel check.

Registration now caches pointers to 128 KiB ranges that lie entirely
inside the allocation. An unaligned slab can span two partial buckets.
The first and last ranges slide inward so they never include a byte
from another slab. A hit must cover the requested address. Small slabs
and misses still use the ordered map. The table occupies up to 1 MiB
on 64-bit targets and 256 KiB on 32-bit targets. Compressed builds do
not include it.

One write lock orders registration and removal. Initialization finishes
before the first record is published. The last owner removes the slab
before the allocation can be reused. Holding a live header orders a
reader after registration and before removal. The relaxed atomic slots
only select an existing allocation. They never publish a record or keep
its owner alive.

I used release builds of `14c04dc9a` on the same Apple M3 Max, with
compressed pointers disabled in the build script, full debug information
and no stripping. The working tree also passed the ordinary
`plain-ptrs` feature checks. Each build had one warmup per mode, two
single-checker runs for retired instructions and four default-checker
runs for peak RSS and wall time. Run order rotated. Output and status
agreed within each workload.

### Comparing with the read lock

The small-project comparison used 72 invocations over three builds.
The new lookup retired 53.55% fewer instructions at the median and
reduced elapsed time by 96.04%. Peak RSS rose 0.03% at the median.
The largest increase was 2.1 MiB on xstate-main. This comparison
measures the plain build only.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| xstate-main | 13.63 → 6.22 (−54.38%) | 300.4 → 302.5 (+0.70%) | 9142.2 → 133.4 (−98.54%) |
| Compiler | 3.81 → 1.82 (−52.30%) | 92.2 → 92.2 (+0.03%) | 1523.0 → 68.2 (−95.52%) |
| Compiler-Unions | 6.54 → 3.04 (−53.55%) | 99.4 → 99.4 (+0.00%) | 2722.4 → 107.9 (−96.04%) |

### Choosing the lookup layout

An earlier prototype looked in both the current and preceding buckets
for 256 KiB ranges. Giving each intersecting bucket its own entry and
using 128 KiB ranges reduced median instructions by 0.22%, peak RSS
by 0.03% and time by 2.10% across these ten projects. The table shows
that prototype followed by the selected layout. The largest increases
were 1.41% in instructions on xstate-main, 0.83% in RSS on drizzle-orm
and 0.96% in time on webpack. The alternative with 256 KiB entries
in both buckets cost 0.48% more instructions at the median than the
selected layout.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 87.40 → 87.24 (−0.18%) | 2842.4 → 2844.4 (+0.07%) | 1070.7 → 1067.3 (−0.32%) |
| xstate-main | 6.22 → 6.31 (+1.41%) | 300.7 → 302.1 (+0.46%) | 135.4 → 132.4 (−2.21%) |
| webpack | 11.54 → 11.41 (−1.14%) | 558.6 → 562.1 (+0.62%) | 175.5 → 177.2 (+0.96%) |
| Compiler | 1.82 → 1.82 (−0.00%) | 92.4 → 92.3 (−0.20%) | 71.4 → 70.0 (−1.86%) |
| Compiler-Unions | 3.04 → 3.04 (−0.21%) | 99.5 → 99.5 (−0.03%) | 108.6 → 105.6 (−2.76%) |
| supabase-studio | 44.19 → 43.96 (−0.52%) | 1918.7 → 1907.8 (−0.57%) | 896.5 → 873.2 (−2.60%) |
| mikro-orm | 44.00 → 43.90 (−0.23%) | 2029.4 → 2018.4 (−0.54%) | 716.6 → 690.1 (−3.70%) |
| drizzle-orm | 6.18 → 6.15 (−0.43%) | 671.0 → 676.5 (+0.83%) | 176.0 → 174.9 (−0.59%) |
| date-fns | 4.80 → 4.80 (−0.11%) | 216.0 → 215.2 (−0.35%) | 138.5 → 135.7 (−2.00%) |
| sentry | 88.58 → 87.85 (−0.83%) | 2734.7 → 2733.9 (−0.03%) | 1341.0 → 1306.1 (−2.60%) |

### Verification

The new integration case reads aligned payloads from both ends of a
slab on another thread while the writer allocates and releases another
slab. Strict-provenance Miri uses just two cache slots to exercise
collisions and fallback. With poisoning, 72 cases passed and six
native-only probes were ignored. The core suites passed 244 default,
248 shared-graph and 232 plain-pointer cases. A failed-program workload
changed a 150 KB root 40 times per run with an older snapshot still
live. All six alternating repeats per build passed the memory limit.
Median RSS growth over those 40 failures changed from 280 to 224 KiB.

Both Clippy configurations, the source lint and the plain-pointer core
checks for Windows, Linux and both WASI targets passed. The compiler
suites ran 15,854 variants with the same three checked, three forced
lazy with checks and five fast differences. All 262 poisoned regression
runs passed.

## Issuing handles at allocation

An address and a lifetime do not describe all the access rights of a
borrow. A scoped function can receive a mutable reference to a field
through a guard, briefly read it and then continue writing. Compressing
the temporary shared reference by address and reading from the base of
the allocation could conflict with the still active mutable borrow.

I reproduced this with a `RefCell<u64>` allocated in a record arena.
Miri reported a protected borrow at handle reconstruction under Stacked
Borrows. Since the native mapping is unavailable to Miri, this experiment
used a 64 MiB aligned boxed allocation in a separate build. It tested
the compressed offsets and pointer publication independently of the OS
reservation. The [Rust pointer documentation](https://doc.rust-lang.org/std/ptr/index.html#provenance)
describes how a reborrow can narrow the accesses allowed by a pointer.

Both handle representations now require an allocator or a published
record. The source file gets its payload handle together with the node
header. A header projection must work for any borrow of the header and
must preserve its address. The checker keeps the original slices for
borrowed mappers. When copying two temporary targets, the checker stores
the pair directly in the graph and keeps the handle from that allocation.

A compile check against all three core builds accepted a borrow through
an existing handle and rejected both removed reference constructors.
The integration cases exercise a projection to the wrong field, a typed
payload read on another thread, and reuse of the temporary target buffer.
In the small compressed build with a stored mapping pointer, all 14
selected checks passed under both Stacked Borrows and Tree Borrows.
The plain build passed 71 strict-provenance Miri cases with poisoning.
Six process and memory probes require native execution.

The native core suites passed 243 default, 247 shared-graph and 231
plain-pointer cases. The compiler suites each ran 15,854 variants with
the same known differences (3 checked, 3 forced lazy with checks and
5 fast). All 262 regression runs passed with poisoning and shared
checks. A 100-edit API session with a package import, an explicit
type dependency and a retained source file matched the pinned Go
compiler on diagnostics, file changes and access to old versions.

## Checking unchanged bundled libraries after an edit

A short-lived project checker was walking every library declaration on
every diagnostic request. A clean walk now sets a bit on that file in
the session's existing library bindings. Each checker still owns its
links, types and diagnostics. The bit has no associated data to publish.
A checker that misses a concurrent update simply walks the file again.

Reuse requires the same ordered set of bound global declarations, all
from the embedded libraries, and equal compiler options. Global scripts,
user augmentations and UMD exports prevent reuse. Only diagnostics
requests use the bits. Cancellation and outstanding work prevent the
shortcut. The program still collects bind and inclusion diagnostics,
and the checker returns any diagnostics already recorded for that file.

The integration case introduces a conflicting declaration of
`Array.length` after two clean checks. Both locations report TS2687,
the next clean version has no errors, and the conflicting snapshot
still returns both errors. A separate sequence of 220 input and option
combinations, including incomplete libraries, agreed with the pinned
Go compiler on semantic and global diagnostics.

I ran the asynchronous API server on the same M3 Max with release
debug information and stripping disabled. A configured module imports
one interface. Each edit changes every function and alternates between
a clean file and TS2322. After checking each version the client releases
the previous one. It also checks the penultimate version after checking
the final version. Runs rotated after one warmup per build. The results
are medians for the entire session including startup and shutdown.

| Workload | Build | Peak RSS, MiB | Instructions, billions | Time, ms |
| --- | --- | ---: | ---: | ---: |
| 120 edits × 250 functions, 7 runs | Original `9cb24ea7c20d` | 136.3 | 47.81 | 3,396 |
| | Before `d80f2435a` | 268.1 | 53.18 | 3,636 |
| | With reuse | 90.0 | 2.76 | 202 |
| 300 edits × 125 functions, `noLib`, 10 runs | Original | 20.7 | 1.87 | 161 |
| | Before | 63.8 | 1.90 | 173 |
| | With reuse | 63.3 | 1.89 | 170 |

All builds agreed on changed files and diagnostics. The first workload
used 34.00% less memory and retired 94.22% fewer instructions than the
original. With libraries disabled there is no such saving. Old syntax
still occupies the update history's graph after the client releases
individual versions.

## Poisoning with the slab's pointer

The plain-pointer allocator used an integer-to-pointer conversion to
fill released regions. With poisoning enabled, strict-provenance Miri
stopped at that conversion in the slice reentry case. Each region
already holds an owner per chunk. Cleanup now traverses the used
ranges and owners in allocation order, checks each range against its
slab, and offsets the original writable pointer. The slabs stay mapped
when poisoned, including if a cleanup callback unwinds.

The plain build no longer exposes provenance to compute handle keys.
Compressed payload and page operations use the base of the same
reservation as handle reads. The remaining exposed address is the
fixed mapping in `reserve`. Miri exercises the plain build because it
cannot model that reservation.

With poisoning and strict provenance, 70 arena, record and pointer
cases passed locally. Six process and memory probes require a native
runner. CI now runs the arena cases in strict mode, exercises poisoning
on four of them, and includes the typed records in the handle checks.

## Plain allocation ownership and slab reuse

Plain-pointer builds use an aligned vector's spare capacity for both
thread arenas and slabs. The allocation has one owner. Its capacity stays fixed,
and the vector's length stays zero. The arena writes the records, tracks
their types and runs their destructors. The [vector's writable pointer](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.as_mut_ptr)
is taken before publishing the owner. Thread arenas and retired addresses keep their backing allocation.
Diagnostic poisoning also keeps released storage mapped.

The current thread can now carve from the beginning of its slab after
the last region releases it, even when a worker released that region.
[Arc::get_mut](https://doc.rust-lang.org/std/sync/struct.Arc.html#method.get_mut)
requires exclusive ownership. A retired slab never rewinds. Poisoning
keeps the region's references alive. The new ownership case failed
before the change, with the next chunk starting 12 KiB into the slab.

Repeated failed API builds exposed heap fragmentation on macOS with
plain pointers. Each trial kept a sibling program alive and changed
the source on every failed build. After five warmups the integration
case checks RSS growth over 40 failures against 2,560 KiB. I rotated
ten trials of each development build, including two lookup experiments.
The cache keeps up to eight 1 MiB heap allocations. Dedicated requests
between 256 KiB and 1 MiB can use these allocations.

| Plain storage | Median RSS growth, KiB | Median peak RSS, KiB | Trials over the limit |
| --- | ---: | ---: | ---: |
| Vector | 5,152 | 35,328 | 7/10 |
| Vector and rewind | 1,832 | 31,592 | 4/10 |
| Vector, rewind and cache | 528 | 30,072 | 0/10 |

Removing the raw heap allocation and deallocation calls left 28 unsafe
sites in the core allocator and 60 at platform and FFI boundaries.
The core count includes both manual thread-safety implementations for
packed slices.

I also compared the rewind on the default compressed-pointer build
with `59d79fd6e`. Ten public projects ran in a rotated four-build
comparison on the same M3 Max with full release symbols. Each mode
had one warmup. Two single-checker measurements supplied retired
instructions and four default-checker measurements supplied peak RSS
and wall time. All 320 invocations agreed on output and status.
Median changes were +0.01% instructions, +0.14% RSS and +0.33% elapsed.
Five projects used fewer instructions, two used less memory and five
ran faster. These results do not establish a speedup for that build.

The core suite passed 242 default, 246 shared-graph and 230 plain
cases. The Miri workflow passed, including the new cross-thread reuse
case. Three compiler passes of 15,854 variants had only the expected
differences (3, 3 and 5). All 262 regression runs passed under
poisoning and shared-object checks.

## API build lifetimes

The command line is parsed once when creating a build handle. Temporary
parse diagnostics end there. Each build owns a fresh configuration and
program graph. A completed build replaces the previous one after rendering
the wire response. A clean uses the last build's graph, including its
cached paths. If a callback unwinds during a replacement, the previous
build is still available for cleaning. Disposing the handle drops it.

An unchanged clean of a missing configuration used to retain a 1 MiB
reservation per request. Thirty-two calls increased the live range from
6 to 38 MiB. Removing the redundant regions stopped this growth. In a
separate test four build and clean cycles left 35,619,044 file bytes and
22,822,444 checker bytes in the session after disposal. An invalid option
in a response file added another 152 file bytes. Both session counters
now stay unchanged.

I changed a response file after creating the handle and alternated valid
and invalid source assignments. The pinned Go compiler and Rust returned
the same statuses, diagnostics, JavaScript, project statistics and deleted
paths. The missing-project comparison also matched. Integration passed
367 with one ignored, Go fourslash passed 4,243 with 408 skipped, and
the Node API passed 1,178 with four skipped, two TODOs and the existing
three soft differences.

These are process medians for the asynchronous CLI API on an M3 Max.
Each of the four release builds had one warmup and eight measured runs
per case in rotated order, with full debug information and no stripping.
One case alternated valid and invalid assignments over 12 build and clean
cycles with one project. The other made 512 clean calls on a missing
project. Elapsed time includes process startup and client requests.

| Workload | Revision | Instructions, millions | Peak RSS, MiB | Elapsed, ms |
| --- | --- | ---: | ---: | ---: |
| Build | `9cb24ea7c20d` | 6,535.5 | 64.8 | 465.3 |
| Build | `5d9eec940` | 6,795.0 | 219.0 | 478.3 |
| Build | `3b6fce981` | 6,795.2 | 219.4 | 474.1 |
| Build | `6719c1c81` | 6,754.8 | 57.4 | 474.4 |
| Clean | `9cb24ea7c20d` | 191.2 | 19.1 | 39.6 |
| Clean | `5d9eec940` | 287.2 | 11.9 | 50.2 |
| Clean | `3b6fce981` | 277.9 | 11.6 | 50.9 |
| Clean | `6719c1c81` | 276.8 | 11.7 | 50.1 |

Compared to the original, peak RSS was down 11.5% for build and 39.0%
for clean. Instructions increased 3.4% and 44.8%, and elapsed time
increased 2.0% and 26.6%. The extra work in request dispatch is
particularly visible on small requests.

### Serving standalone requests

The standalone transport now dispatches directly to a session on the
serving thread. The session owns the graph until the connection closes.
The LSP still runs its requests on scoped workers.

I repeated the two API comparisons with the same settings, fixtures
and eight-run rotation. The build responses and emitted files matched
the reference. Peak RSS for 512 clean calls fell 43% and instructions
fell 12.8% relative to the original. For build and clean cycles peak
RSS fell 12.2% while instructions and elapsed time increased 0.6% and
0.7%. The last column includes startup and client work.

| Workload | Revision | Instructions, millions | Peak RSS, MiB | Elapsed, ms |
| --- | --- | ---: | ---: | ---: |
| Build | Original | 6,537.0 | 65.0 | 455.2 |
| Build | Owned builds | 6,754.7 | 57.4 | 467.6 |
| Build | Direct dispatch | 6,750.7 | 57.0 | 473.2 |
| Build | Direct dispatch and base offset | 6,575.8 | 57.1 | 458.4 |
| Clean | Original | 191.0 | 19.1 | 41.7 |
| Clean | Owned builds | 276.6 | 11.7 | 51.2 |
| Clean | Direct dispatch | 167.5 | 10.9 | 37.1 |
| Clean | Direct dispatch and base offset | 166.5 | 10.9 | 38.2 |

The direct-dispatch prototype predates the missing-configuration
diagnostic cache. The last build includes that cache and the reservation
change below.

## Publishing the compressed reservation

Before the first allocation, an aligned address could pass
`ArenaPtr::try_from_ref` even though there was no mapping. Rust permits a
[zero-sized reference](https://doc.rust-lang.org/std/ptr/fn.without_provenance.html)
at that address. Computing a nonzero [pointer offset](https://doc.rust-lang.org/std/primitive.pointer.html#method.add)
from an unmapped base would still require an allocation.

The allocator now publishes the mapping after exposing its provenance.
Only conversion from an external reference needs to acquire that state.
Normal allocation already holds a live block. Dereferencing a handle now
[adds its offset](https://doc.rust-lang.org/std/primitive.pointer.html#method.wrapping_add)
to the base, preserving the provenance of the original mapping. The
handle still occupies four bytes. The offset calculation is safe Rust.
The final read still requires the allocator's guarantee that the typed
object is live.

The isolated regression failed before the fix and passed on macOS and
Linux afterwards. It also verifies conversion of a field inside an array.
The core suite passed 240 native cases, 244 with a shared graph, 228
with plain pointers and 241 on Linux x86-64. Three compiler passes of
15,854 variants had only the expected differences (3, 3 and 5).
All 262 regression runs passed with poisoning and shared-object checks.

The first version of the publication check reconstructed each reference
from the referent's integer address. Instructions increased on all ten
projects, with a median increase of 2.66% relative to `dae3e604d`.
Using the base offset with the same publication check brought that
median to −0.10%. Median peak RSS and elapsed time rose 0.14% and 0.48%.
These are two separate comparisons against the same baseline, including
the intervening API and empty-region changes. Each comparison used
four release builds in rotated order with symbols enabled, one warmup,
two single-checker measurements and four default-checker measurements.
All 320 invocations per comparison agreed on output and exit status.
The base-offset build passed 241 core cases, 245 with a shared graph
and 229 with plain pointers. Three runs of 15,854 variants kept the
same known differences. All 262 poisoning checks passed.

## Windows pipe descriptor ownership

The transport exported a tuple constructor and a writable pointer
field for an owner whose destructor calls
[LocalFree](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-localfree).
Safe code could supply a pointer that Windows never allocated.
The owner now accepts only non-null results at the
[SID](https://learn.microsoft.com/en-us/windows/win32/api/sddl/nf-sddl-convertsidtostringsidw)
and [descriptor](https://learn.microsoft.com/en-us/windows/win32/api/sddl/nf-sddl-convertstringsecuritydescriptortosecuritydescriptorw)
conversion sites. Callers can use `as_ptr()` while the owner is live.
The integration test owns the results of its independent Win32 queries.

Two external Rust examples could construct the owner and replace its
pointer before the change. Both now fail the privacy check. The normal
factory call compiled both times. Windows x86-64 checks and strict Clippy
covered the integration binary. The 39 transport tests ran on macOS.
The Windows pipe test still needs a Windows host to run.

## Benchmark correction

Use the corrected version 284 comparison below for the catalog. The local
benchmark cache had the pinned commits but lacked the Drizzle ORM and
date-fns configuration overlays. Both commands stopped at configuration
diagnostics. Earlier tables with about 1.5 and 3 billion instructions
respectively measured that shorter path. Their two rows and aggregate
figures should not be used to assess type checking.

I checked the bytes of all eight overlay files across seven projects
and verified that all 22 projects reported types and instantiations.
With one checker Drizzle ORM reported 1,986,684 instantiations and
date-fns reported 78,806. I repeated the two affected projects with
the same executable hashes, settings and rotation. This replaces 66 of
the 726 samples in the version 284 comparison and 64 of 320 in the
node layout trial.

In that trial, packing the range and flags together saved 1.98% peak
RSS at the median and cost 1.92% in instructions. Storing the two
common flags in place saved 2.02% RSS and cost 1.58% in instructions.
Packing only the range saved 0.60% RSS and 1.16% elapsed time but
increased instructions on all ten projects. None of these layouts
landed.

## Dropping arena records during unwinding

A panic in the first destructor of a six-record arena left the other
five records undropped. A [cleanup guard](https://doc.rust-lang.org/nomicon/exception-safety.html)
now owns the remaining entries and the slabs after cleanup callbacks
and address removal complete. The iterator advances before calling a
destructor. Rust takes care of any remaining elements within that slice.
The guard resumes with the next entry, then releases, retires or poisons
the storage. As before, a callback that unwinds before removing external
references leaves the storage mapped.

The regression checks a scalar, the first element of one slice and the
last element of another. It verifies the original panic, order and exact
number of destructor calls and passed strict-provenance Miri with leak
detection. The Miri workflow passed 78 with seven ignored. The integration
runs passed 727 cases with four ignored, 673 with a shared graph and
658 with plain pointers. Three compiler runs of 15,854 variants had
only the known differences (3, 3 and 5). All 262 regression cases
passed with poisoning and shared-object checks.

## Scoped contextual property lookups

A contextual union can be visited several times for one literal. Earlier
queries cloned an Arc to keep the position list alive during recursion.
The checker now borrows the list and the lookup name from its semantic
graph. A union where every position contributes needs no list. For a
large union of intersections, the checker can instead keep one property
symbol per arm. The symbol must be the only concrete property. A later
lookup reads its current type from the symbol links. It never saves
the resolved type across a recursive check. Unresolved links, exact
optional properties, tuples and generic mapped types keep the full
lookup. A change of member epoch invalidates the remaining shortcuts, including partway through a query.

I compared the short path with a fresh lookup at each hit in a debug
build. The original diagnostics and exit status matched for all 22
projects with one checker and for five with the default count. The
regression fixture uses 256 intersections, a mapped property, overlapping
concrete properties, an index signature and an optional property. The
pinned Go compiler produced its three expected diagnostics.

All 262 regression runs passed with arena poisoning and shared-object
checks. Five runs of 15,854 compiler variants had only the known
differences (3, 3, 3, 3 and 5). Integration selections passed 727 with
four ignored by default, 672 with a shared graph and 657 with plain
pointers. Strict-provenance Miri passed 77 with seven ignored. The Go
fourslash suite passed 4,243 with 408 skipped, and the Node API suite
passed 1,178 with four skipped, two TODOs and three soft mismatches.

The three release builds used full debug symbols on the same Apple M3
Max. I rotated their order with one warmup each, three single-checker
runs for instructions and six default-checker runs for RSS and time.
All 726 invocations agreed on output and exit status. The columns below
compare version 278 with version 284. In addition to these lookups the
latter includes the Darwin memory query change described below.

The median project changed by −0.01% in instructions, −0.04% in RSS
and +0.31% in time. Supabase Studio retired 6.07% fewer instructions
and finished 3.89% sooner. The earlier trial of this representation
also reduced its instructions by 4.61% and time by 4.59%. On LobeHub
the instruction median rose 0.80%. Both builds had runs near 155.45
and 156.70 billion, in different proportions. Formbricks also varied
across runs. I would not attribute either difference to this change.

Compared with the original `9cb24ea7c20d` in the same rotation, version
284 used 3.18% less peak RSS at the median, retired 0.08% more
instructions and took 3.77% longer. VS Code still used 10.74% more
peak RSS. MikroORM took 10.48% longer with the default checker count
and 11.0% longer with one checker.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.40 → 70.40 (−0.00%) | 2083.6 → 2086.4 (+0.13%) | 895.3 → 894.4 (−0.11%) |
| xstate-main | 5.38 → 5.38 (−0.08%) | 218.7 → 218.5 (−0.10%) | 120.8 → 119.2 (−1.30%) |
| webpack | 9.21 → 9.20 (−0.04%) | 407.0 → 409.7 (+0.67%) | 143.4 → 144.5 (+0.73%) |
| mui-docs | 34.21 → 34.18 (−0.09%) | 1179.4 → 1168.0 (−0.96%) | 1059.5 → 1066.2 (+0.64%) |
| Compiler | 1.46 → 1.46 (+0.04%) | 74.1 → 74.0 (−0.15%) | 59.5 → 60.7 (+2.02%) |
| Compiler-Unions | 2.43 → 2.43 (+0.04%) | 79.2 → 79.0 (−0.29%) | 90.7 → 92.0 (+1.42%) |
| cal-diy | 27.25 → 27.24 (−0.05%) | 1459.9 → 1466.8 (+0.47%) | 660.9 → 652.6 (−1.24%) |
| formbricks-web | 36.94 → 35.94 (−2.72%) | 1657.5 → 1664.0 (+0.39%) | 733.5 → 741.9 (+1.14%) |
| supabase-studio | 40.12 → 37.68 (−6.07%) | 1370.0 → 1371.5 (+0.11%) | 830.4 → 798.1 (−3.89%) |
| t3code-server | 30.53 → 30.53 (+0.01%) | 1380.6 → 1380.0 (−0.05%) | 650.3 → 632.5 (−2.73%) |
| mikro-orm | 37.05 → 37.05 (+0.00%) | 1383.8 → 1392.6 (+0.64%) | 589.6 → 603.5 (+2.35%) |
| next-packages-next | 15.18 → 15.18 (−0.02%) | 536.1 → 538.8 (+0.50%) | 241.0 → 239.6 (−0.57%) |
| next-root | 16.83 → 16.80 (−0.14%) | 446.7 → 448.4 (+0.38%) | 405.1 → 407.3 (+0.55%) |
| storybook | 8.71 → 8.71 (+0.01%) | 390.9 → 386.5 (−1.12%) | 171.5 → 171.6 (+0.07%) |
| nuxt | 8.71 → 8.71 (+0.08%) | 400.8 → 400.6 (−0.03%) | 197.7 → 196.3 (−0.70%) |
| playwright | 6.49 → 6.50 (+0.19%) | 373.9 → 376.3 (+0.64%) | 131.2 → 127.5 (−2.82%) |
| drizzle-orm | 5.37 → 5.37 (+0.08%) | 460.8 → 456.1 (−1.03%) | 150.6 → 153.9 (+2.20%) |
| typeorm | 6.85 → 6.85 (+0.01%) | 224.5 → 224.4 (−0.04%) | 177.5 → 177.2 (−0.17%) |
| date-fns | 4.20 → 4.18 (−0.36%) | 169.1 → 169.1 (+0.05%) | 127.9 → 130.7 (+2.25%) |
| opencode-core | 21.95 → 21.95 (−0.02%) | 1529.4 → 1526.6 (−0.19%) | 823.0 → 855.7 (+3.97%) |
| lobehub | 155.45 → 156.69 (+0.80%) | 5503.4 → 5497.7 (−0.10%) | 3987.5 → 4018.7 (+0.78%) |
| sentry | 73.85 → 73.41 (−0.59%) | 1964.3 → 1963.1 (−0.06%) | 1163.8 → 1141.7 (−1.90%) |

## Darwin memory readings

The driver and the checker's memory limit now share one typed Darwin
query. The driver reads resident size and preserves its KiB rounding.
The checker still uses physical footprint with a five-millisecond cache.
The output is the fixed [revision 1 prefix of task_vm_info](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/mach/task_info.h).
The [Mach task query](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/task.c)
and [proc_taskinfo](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/bsd_kern.c)
read resident size from the same task ledger.

I sampled the old RSS query before and after each new reading in one
process, growing a live buffer by 4 MiB between batches. All 1,600
triples matched. Resident size grew from 7.0 to 35.1 MiB, and physical
footprint from 5.7 to 33.8 MiB. Six API memory tests and the graph
ownership reporting test passed. Two unsafe blocks left the source
inventory, which now lists 91 sites.

## Pointer width and reservation support

A 32 GiB reservation overflowed `usize` on i686. On 32-bit Unix,
`P` now stores a native reference and stays four bytes wide. A shared
`u64` uses `AtomicU64` directly so its alignment comes from the atomic.
On i686 the scalar can start on a four-byte boundary. An atomic swap
requires eight-byte alignment. The integration case allocates both
widths in order and swaps the shared word from another thread.

FreeBSD and DragonFly BSD do not define `MAP_NORESERVE`. Their 64-bit
builds reserve the same address range with a [private anonymous
mapping](https://man.freebsd.org/cgi/man.cgi?format=html&query=mmap&sektion=2)
and no access. Commitment and zeroing still follow the chunk owner.
Both pointer configurations now compile for the core and watcher on
x86-64 FreeBSD, DragonFly BSD, NetBSD and OpenBSD. The checker also
compiled for i686 FreeBSD. This is cross-compilation coverage only on BSD.

I ran the Linux integration binaries under QEMU. The x86-64 build
passed all 387 cases in the core, AST, checker and watcher. The i686
build passed all 373 cases, followed by four cell tests including the
new alignment case. The new test passed strict-provenance Miri, and
the Miri workflow passed 77 with seven ignored. The native selections
passed 667 default, 671 shared-graph and 656 plain-pointer cases,
followed by four, eight and four cell tests including the new case.

## Owning the kqueue registrations

Each vnode now lives in one directory entry as an `OwnedFd`. Removing
a path or dropping the subscription map closes that descriptor. The
reverse index only records its number. Failure during setup drops the
unpublished owners too. This removes the public raw-descriptor closer,
the cloned owners, and the queue and pipe sentinels. The Linux and
kqueue workers now share shutdown logic. The event loop borrows its
queue without holding the lock while it waits.

The kqueue backend uses `nix::sys::event::Kqueue` for typed changes and
event batches. A watch can end while the queue stays live, as in the
[kqueue interface](https://man.openbsd.org/kqueue.2).
The only remaining unsafe operation in this module reads the Darwin
file limit. The source inventory has 93 sites and two manual thread
traits.

All nine macOS kqueue cases passed, including descriptor reuse, inode
replacement and exhaustion. The serial watcher suite passed 56 of 57.
The unrelated FSEvents burst reported one overflow, also observed on
the original build. On Linux the write-settling case missed a save
once during a concurrent build. It passed five repeats, then the full
43-case Linux suite passed under QEMU. Strict macOS and Linux Clippy
passed. Plain-pointer builds of the watcher and its tests checked on
FreeBSD, NetBSD, OpenBSD and DragonFly BSD. The compressed builds
exposed a missing allocator flag on FreeBSD and DragonFly BSD.

## Owned Linux watch descriptors

An inotify thread now owns its queue and both ends of the shutdown
pipe as [owned file descriptors](https://doc.rust-lang.org/std/os/fd/struct.OwnedFd.html).
Watch operations borrow the queue while the loop is live. Shutdown
writes under the teardown lock, then releases it while waiting. The
polling thread drops its local reference before clearing the shared
one and notifying waiters. A failed setup drops any descriptors it
already acquired.

The [rustix inotify reader](https://docs.rs/rustix/latest/rustix/fs/inotify/index.html)
borrows each event from an 8 KiB buffer. We drain the nonblocking
queue before notifying the touched watchers. As in the pinned Go
backend, the buffer and list of touched watches survive between polls.
The Rust implementation keeps its existing write-settling option.
Both the loop and event handling forbid unsafe code. Ten native sites
leave the inventory, which now has 106 entries.

I ran the x86-64 Linux dev test binary under QEMU with a Linux 6.18
kernel and a temporary filesystem. All 42 original integration cases
passed on both builds. All 43 passed after adding the isolated case
for two simultaneous subscriptions. Ten more runs verified that the
two pipe descriptors and one inotify instance remain open after the
creator drops, then close on final handle release. Strict Linux
Clippy passed for the watcher crate. These runs check behavior and
descriptor counts. I excluded emulated timings from performance results.

## Isolating writes after library publication

The pinned Go checker merges into a transient symbol in place and
clones other targets. Its merge map resolves each declaration with
one lookup. Sharing standard library bindings across checker lifetimes
adds an exception in Rust. After publication a transient target can
also belong to another checker. Both the publisher and its readers now
copy that target and its tables on the first late write, and redirect
the original declarations in their own merge maps. They reuse the
same private copy for subsequent writes through an old handle.

I exercised this boundary by merging a member into the library's
merged Array interface from each of two project versions. The test
failed on the previous code because the merge returned the published
symbol. The check now passes, including a second collision. This
constructs a collision through the checker API. It does not depend on
a particular library version having a duplicate computed member.

The reference Go server and the dev build agreed on 802 hover and
diagnostic replies. The default integration selection passed 727
cases with four ignored. Shared graph and plain pointer builds passed
671 and 656 cases in the storage and compiler suites. The compiler ran
15,854 variants in three modes with the known three, three and five
differences. All 260 regression runs passed with poisoning. Fourslash
passed 4,243 groups with 408 skipped. The Node API passed 1,178 with
four skipped, two TODOs and three known soft differences. The Miri
workflow passed 77 checks with seven ignored.

The eight-version edit sequence that adds and removes global members
also matched the Go server. I repeated the [two-file workload](#language-server-program-construction)
with and without the publication check, starting from `dc7327982`.
Each comparison used full release debug information, no stripping, a
warmup per build and alternating pairs on the M3 Max. All replies
matched. The server can start different numbers of background checkers.
At 1,600 edits the initial 12 pairs had median changes of +1.62% in
instructions, +1.88% in peak RSS and −1.89% in elapsed time. Another
32 pairs had changes of −0.64%, −1.02% and +0.75%. Across both sets,
instructions were lower in 24 pairs, RSS in 23 and time in 22.

| Edits | Pairs | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| ---: | ---: | ---: | ---: | ---: |
| 400 | 18 | 1.369 / 1.298 | 51.81 / 49.57 | 136.8 / 137.8 |
| 800 | 14 | 2.477 / 2.440 | 53.89 / 52.83 | 250.6 / 248.4 |
| 1,600 | 44 | 4.637 / 4.626 | 56.97 / 56.83 | 469.7 / 470.1 |

A separate CLI comparison used the same pair, rotated with two other
experiments. There was one warmup in each mode, two single-checker
instruction counts and four default-checker measurements of peak RSS
and time. All 320 results matched. The CLI does not enable the cache.
Median instructions rose 0.03%, peak RSS fell 0.05% and time fell 0.35%.
The largest time increase was 2.48% on vscode.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.39 → 70.41 (+0.03%) | 2084.0 → 2087.5 (+0.17%) | 887.9 → 909.9 (+2.48%) |
| xstate-main | 5.39 → 5.38 (−0.13%) | 218.6 → 218.0 (−0.25%) | 119.6 → 121.1 (+1.25%) |
| webpack | 9.20 → 9.20 (+0.03%) | 407.4 → 407.6 (+0.05%) | 146.1 → 146.5 (+0.22%) |
| Compiler | 1.47 → 1.47 (−0.11%) | 74.0 → 73.9 (−0.08%) | 62.3 → 62.0 (−0.53%) |
| Compiler-Unions | 2.43 → 2.43 (+0.03%) | 78.9 → 78.6 (−0.33%) | 92.1 → 90.7 (−1.55%) |
| supabase-studio | 40.18 → 40.16 (−0.03%) | 1363.8 → 1366.9 (+0.23%) | 823.4 → 824.1 (+0.08%) |
| mikro-orm | 37.23 → 37.05 (−0.47%) | 1402.3 → 1389.6 (−0.91%) | 607.3 → 601.8 (−0.90%) |
| drizzle-orm | 1.49 → 1.49 (+0.24%) | 92.1 → 92.1 (−0.02%) | 44.9 → 44.8 (−0.16%) |
| date-fns | 2.85 → 2.85 (+0.30%) | 134.5 → 134.0 (−0.31%) | 118.2 → 116.7 (−1.26%) |
| sentry | 73.81 → 73.87 (+0.09%) | 1961.9 → 1967.8 (+0.30%) | 1151.1 → 1130.9 (−1.75%) |

## Owning compressed allocations

`reserve::alloc_chunk` now returns a `Chunk` that owns the committed
range. This changes the low-level Rust allocator API. Code that used a
raw pointer and `release_chunk` should keep the owner, use `as_ptr()`
only while it lives and let [Drop](https://doc.rust-lang.org/std/ops/trait.Drop.html)
release the pages. The owner stores both offset and length in granules.
It takes eight bytes and retains the full size rounded for huge pages.

The last reference to a slab moves its chunk into the bounded cache or
drops it. A cache hit transfers ownership back to a new slab. Only
permanent thread allocations and retired address ranges suppress
destruction through [ManuallyDrop](https://doc.rust-lang.org/std/mem/struct.ManuallyDrop.html).
Plain allocations keep their allocator pointer and original layout.
The source inventory now counts 30 allocator and handle sites and 86
platform boundary sites. The only manual thread traits are the two
implementations for packed slice borrows.

The new integration case moves an allocation to a different thread,
drops it there and reuses the full rounded range while its neighbour
stays live. Core passed 237 default, 241 shared-graph and 226 plain
pointer cases. The Linux cross-check included the tests. Miri passed
77 checks with seven ignored, using plain pointers. It does not exercise
the native reservation. Three compiler runs of 15,854 variants reported
the existing three, three and five known differences. All 260 regression
runs passed under poisoning.

The optimized dev run across all 36 Rust binaries had 2,154 passes,
eight ignored and two failures. All 168 CLI cases passed in isolation,
including the watch case. I compared the remaining macOS 10,000-file
stress case against `9cb24ea7c20d` using the same dev optimization level,
assertions and test source. Both builds reported native FSEvents
overflows on all six alternating pairs. The original reported two to
five overflows per run and the candidate two to six. The test still
fails on any overflow. A repeat of the standard dev watcher suite passed
56 cases and failed this one. The same suite passed in an earlier
workspace run on this revision.

I compared the release builds of `dc7327982` and the new owner on the
M3 Max with full debug information and stripping disabled. I rotated
these with two checker experiments. Each build had one warmup in each
mode, two single-checker instruction counts and four default-checker
RSS and time measurements. All 320 runs matched on exit status and output
within each project and mode. Median instructions rose 0.14%, peak
RSS fell 0.02% and elapsed time fell 0.58%. The largest instruction
increase was 1.11% on drizzle-orm and the largest RSS increase was
0.73% on webpack. The owner eliminates the caller's responsibility
for matching a release size to the original request. I don't infer
a consistent speed change from this comparison.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.03 → 70.58 (−0.63%) | 2082.5 → 2086.0 (+0.17%) | 915.3 → 903.0 (−1.34%) |
| xstate-main | 5.38 → 5.39 (+0.28%) | 219.0 → 218.8 (−0.11%) | 120.9 → 120.6 (−0.25%) |
| webpack | 9.21 → 9.21 (−0.05%) | 406.2 → 409.1 (+0.73%) | 147.6 → 143.4 (−2.84%) |
| Compiler | 1.46 → 1.47 (+0.16%) | 74.2 → 74.0 (−0.21%) | 62.3 → 60.9 (−2.35%) |
| Compiler-Unions | 2.43 → 2.43 (−0.05%) | 78.9 → 78.9 (+0.07%) | 91.9 → 88.4 (−3.89%) |
| supabase-studio | 40.08 → 40.16 (+0.21%) | 1370.2 → 1368.4 (−0.13%) | 824.6 → 820.4 (−0.50%) |
| mikro-orm | 37.05 → 37.05 (+0.01%) | 1403.6 → 1404.9 (+0.09%) | 593.8 → 603.1 (+1.57%) |
| drizzle-orm | 1.51 → 1.53 (+1.11%) | 92.4 → 92.3 (−0.15%) | 47.0 → 47.4 (+0.81%) |
| date-fns | 2.85 → 2.85 (+0.13%) | 134.5 → 134.2 (−0.24%) | 117.6 → 118.3 (+0.65%) |
| sentry | 73.76 → 73.90 (+0.19%) | 1962.4 → 1966.1 (+0.18%) | 1150.1 → 1142.5 (−0.66%) |

## Reusing standard library bindings in project checkers

Scoped project checkers now borrow the session's last set of merged
standard library symbols. Reuse follows the [incremental compilation
principle of checking dependencies](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html).
The key contains every contributing bound source file in order, including
external library modules with global augmentations. Each file must match
the embedded library on the initial merge. Subsequent hits require the
same bound records. User scripts, global exports, other augmentations
and pattern modules take the ordinary path. The checker skips publication
when the merge reports diagnostics, creates types or defers ambient modules.

The session owns a single entry. A checker copies the symbol merge map
under a mutex and owns all its semantic links, types and resolution state.
The shared symbols and their declarations have the file graph's lifetime.
A changed library set can replace the entry without invalidating handles
in an older program. Direct API handles and shared graph forks are
unchanged. Old versions of user syntax can still accumulate in the
file graph.

An instrumented run used the [two-file edit workload](#language-server-program-construction).
Over the second 100 edits the file graph allocated 24,864 symbol tables
before reuse and 600 after. The number of background checker starts
varies. From the first request to edit 200, resident file graph storage
grew from 10.06 to 19.33 MiB before and 10.05 to 11.66 MiB after.
These are measurements of graph storage, excluding backing maps on
the heap.

I compared the release builds before and after sharing, with full
debug information and stripping disabled, default project checkers,
one warmup per build and alternating order. Each number is the median
for the server process, including startup and shutdown. All replies
matched. All 48 pairs used less memory and fewer instructions. The
new build finished sooner in 47. In the slowest 800-edit pair, it
took 1,040 ms against 449 ms. Its peak RSS also varied from 51 to
124 MiB across those runs. These results describe this edit workload.

| Edits | Pairs | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| ---: | ---: | ---: | ---: | ---: |
| 400 | 20 | 2.805 / 1.358 | 117.83 / 51.40 | 233.0 / 138.3 |
| 800 | 16 | 5.433 / 2.467 | 190.00 / 54.20 | 437.5 / 246.3 |
| 1,600 | 12 | 10.712 / 4.665 | 335.41 / 57.08 | 845.6 / 466.8 |

I compared diagnostics across eight versions with the pinned Go server,
adding and removing a global Array member from both a module and a
script. The project integration case also queries the original program
concurrently with an edit. The diagnostic and hover workload matched
Go on all 802 replies. The six default integration suites passed 726
cases with four ignored. The shared graph and plain pointer selections
passed 669 and 655 cases. All five compiler modes ran 15,854 variants,
with the existing three known differences in four modes and five in
fast mode. All 260 regression runs passed. Fourslash passed 4,243 groups
with 408 skipped. The Node API passed 1,178 with four skipped, two TODOs
and the three known soft differences. The Miri workflow passed 77 cases
with seven ignored. Linux and WebAssembly cross-checks passed.

## Language server program construction

The project no longer creates and enters a scratch region for each
program build. In an instrumented pass of the 205 project cases,
all 362 builds, including updates, reserved 64 KiB apiece and used
zero bytes there. Those reservations were temporary and did not
all coexist. The same pass after removal logged the same number of
builds. `TSRS_REGION_LOG=1` now records the source file count instead.
File versions, configurations, retained program records and checker
leases keep their existing owners. The session still owns old syntax
when the parse cache evicts an entry.

I used a two-file strict TypeScript project with a numeric type alias
and made 400 incremental changes to one initializer, alternating
strings and numbers. Each version, including the initial state,
requested a diagnostic report and a hover. All 802 replies matched
the pinned Go server on the diagnostic code, message, severity, source,
ranges and hover contents.

I compared unstripped release builds of `100d3e758` and the region
removal, using a warmup per build, alternating order and the default
server configuration. The table gives medians for the whole server
process including startup and shutdown. At 400 edits, 27 of 48 pairs
used fewer instructions, 32 used less memory and 18 finished sooner.
The two rounds of 12 and 36 pairs differed in the direction of the
wall time change (+1.11% and −0.24%). At 800 edits, nine of 18 pairs
used fewer instructions, eleven used less memory and nine finished
sooner. This removes an unused allocation scope. The change does
little to the overall cost of a session.

| Edits | Pairs | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| ---: | ---: | ---: | ---: | ---: |
| 400 | 48 | 2.8065 / 2.8060 | 117.98 / 117.91 | 230.18 / 230.61 |
| 800 | 18 | 5.4227 / 5.4222 | 190.05 / 189.95 | 437.74 / 437.47 |

The compiler, project, API, language service and LSP suites passed
684 cases with four ignored. Two file watchers failed and three socket
cases stalled in the sandbox. All 80 LSP cases passed when run with
local watcher and socket access. The shared graph and plain pointer
runs passed 668 and 654 cases. The rebuilt Fourslash server passed
4,243 groups with 408 skipped. Node API passed 1,178, with four skipped,
two TODOs and the same three soft differences in profiling and oversized
transport frames.

## Reserving storage for sequential checker links

A group maps 128 IDs to initialized values. At the ninth insertion the
store used to grow its vector from eight to 16 entries and then add 16 at
a time. When that ninth insertion is for ID offset eight, it now reserves
space for the whole group once. Other insertions keep the smaller growth
steps. The prediction affects capacity only. Every absent slot keeps its
sentinel, including in copies of a partially filled group.

In a separate instrumented run with the default checker count, I counted
symbol groups with the ninth value at offset eight and checked how many
eventually had at least 120 entries.

| Project | Groups matching the prediction | Groups reaching 120 entries |
| --- | ---: | ---: |
| vscode | 27,684 | 26,482 |
| supabase-studio | 26,472 | 25,938 |
| webpack | 7,061 | 6,748 |
| sentry | 38,386 | 37,742 |

The table below isolates this change against `abfd082b3` with the same
four-build method as the file worker comparison. All 288 invocations
matched. Instructions fell on all nine projects, by 0.11% at the median.
Median RSS fell 0.02% and elapsed time fell 0.68%, with five reductions
each. Reserving symbol IDs early yielded −0.05%, −0.09% and +1.10%
respectively. Testing a spread filter in the ordinary member lookup
yielded +0.11%, +0.01% and −0.01%. Neither experiment landed.

The combined binder and link changes passed 346 checker, compiler and
project cases. Three compiler runs of 15,854 variants each had the usual
three, three and five known differences. All 260 regression runs passed.
The Miri workflow passed 77 cases with seven ignored, including the
cross-thread file writer case and a group with a missing earlier ID.
The pinned nightly had warned about reaching its recursion limit while
checking the payloads' thread safety. The checker integration harness
now permits depth 256 and the workflow ran without warnings.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.64 / 70.56 (−0.11%) | 2084.7 / 2083.3 (−0.07%) | 990.1 / 974.1 (−1.62%) |
| xstate-main | 5.40 / 5.39 (−0.12%) | 219.0 / 218.4 (−0.27%) | 122.3 / 120.9 (−1.20%) |
| webpack | 9.24 / 9.23 (−0.15%) | 409.0 / 408.3 (−0.17%) | 149.0 / 149.0 (+0.04%) |
| Compiler | 1.47 / 1.47 (−0.09%) | 74.0 / 74.0 (+0.06%) | 63.0 / 61.0 (−3.07%) |
| Compiler-Unions | 2.44 / 2.44 (−0.07%) | 79.1 / 79.0 (−0.02%) | 89.5 / 89.9 (+0.38%) |
| supabase-studio | 40.19 / 40.18 (−0.04%) | 1364.5 / 1368.0 (+0.25%) | 871.2 / 840.6 (−3.52%) |
| mikro-orm | 37.13 / 37.07 (−0.17%) | 1393.0 / 1410.5 (+1.26%) | 603.1 / 598.9 (−0.68%) |
| drizzle-orm | 1.50 / 1.50 (−0.12%) | 92.2 / 92.2 (−0.03%) | 47.6 / 47.8 (+0.57%) |
| date-fns | 2.86 / 2.86 (−0.05%) | 134.5 / 134.9 (+0.27%) | 118.4 / 121.9 (+2.92%) |

## Borrowing the file worker during binding

A binder borrows the current worker from the file graph once. It uses
that borrow to construct symbols, their first declaration slots and flow
nodes. The borrow cannot leave the thread. Published records still borrow
the graph, and records with destructors use its typed writer. A scoped
thread case builds a symbol and a flow node using a buffered graph. The
owner then reads the table, declaration and flow node after the thread
has exited.

The default, shared-graph and plain-pointer selections passed 222, 667
and 653 cases including that case. Strict-provenance Miri passed it and
17 other symbol cases. The separate exhaustive growth and deletion case
also finished successfully under Miri on the earlier symbol build. The
three compiler runs covered 15,854 variants each with three, three and
five known differences. All 260 regression runs passed.

I compared the same baseline as the resolver catalog (`abfd082b3`) with
the file worker change and two separate experiments. Release settings,
machine and checker modes match that catalog. One warmup per mode preceded
two single-checker measurements and four default measurements, rotating
the four builds. All 288 invocations agreed on diagnostics and exit status.

With the file worker, median instructions fell 0.22% (all nine projects),
peak RSS fell 0.16% (seven projects) and wall time fell 0.34% (six
projects). A preliminary binder build also reduced instructions on all
nine. A few individual instruction counts varied between runs of the
same build, especially on vscode.

The other two experiments remain out of the build. A name filter on
spread types in contextual lookups changed the medians by +0.03%,
−0.07% and +0.46% for instructions, RSS and time. Storing union property
names and result slices in the checker graph changed them by +0.02%,
−0.01% and +0.45%. The table compares the baseline and file worker.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.63 / 70.47 (−0.23%) | 2082.9 / 2081.1 (−0.09%) | 895.3 / 893.4 (−0.21%) |
| xstate-main | 5.40 / 5.39 (−0.10%) | 218.5 / 218.8 (+0.14%) | 121.9 / 121.4 (−0.48%) |
| webpack | 9.24 / 9.22 (−0.22%) | 407.3 / 407.1 (−0.05%) | 145.4 / 146.2 (+0.54%) |
| Compiler | 1.47 / 1.47 (−0.44%) | 74.2 / 74.0 (−0.18%) | 61.2 / 61.0 (−0.34%) |
| Compiler-Unions | 2.44 / 2.43 (−0.17%) | 79.1 / 78.8 (−0.40%) | 89.3 / 89.9 (+0.73%) |
| supabase-studio | 40.72 / 40.13 (−1.43%) | 1371.9 / 1363.2 (−0.64%) | 839.4 / 820.3 (−2.28%) |
| mikro-orm | 37.12 / 37.10 (−0.05%) | 1391.7 / 1398.5 (+0.48%) | 601.1 / 596.9 (−0.69%) |
| drizzle-orm | 1.50 / 1.49 (−0.42%) | 92.2 / 92.1 (−0.16%) | 47.4 / 47.1 (−0.72%) |
| date-fns | 2.86 / 2.86 (−0.03%) | 135.1 / 134.6 (−0.40%) | 122.3 / 124.5 (+1.76%) |

## Catalog after the resolver changes

The three columns show the original compiler (`9cb24ea7c20d`), the
pre-emit build (`76a191598`) and the build with the new resolver and
symbol paths (`abfd082b3`). Percentages compare the last with the first
two. All builds used the same M3 Max and release settings with full debug
information and no stripping. I rotated their order and used one warmup
per mode followed by three single-checker measurements for retired
instructions and six with the default checker count for peak RSS and
elapsed time. All 726 invocations agreed on output and exit status for
their project and checker count.

Relative to the original, median peak RSS fell 3.09% (16 projects used
less). Instructions increased 0.46% (five used fewer) and wall time rose
4.34% (three ran faster). The largest RSS increases were on vscode
(+10.86%), next-root (+2.46%) and sentry (+2.16%). The largest wall
increase was on supabase-studio (+10.90%). Relative to the pre-emit
build, median instructions fell 0.28% (20 projects used fewer), peak RSS
rose 0.06% and elapsed time fell 0.43% (14 ran faster).

I also repeated five pairs with `--extendedDiagnostics` and the default
checker count. After one warmup and six alternating measurements per
build, median check time rose from 453 to 524.5 ms for supabase-studio
and from 579.5 to 624 ms for vscode. Parsing took 257.5 ms in both
builds for supabase-studio and fell from 199 to 195.5 ms for vscode.
Check time also rose on webpack (90.5 to 99.5 ms), xstate-main (65 to
68 ms) and mui-docs (601.5 to 635.5 ms).

The debug build matched the original single-checker results for all
22 projects. The Miri workflow now covers borrowed handles, concurrent
publication, compact symbol layouts and checker links. All 18 selected
core, AST and checker cases passed locally under strict provenance
with plain pointers. The workflow also had an invalid YAML scalar and
two old filters that selected zero cases. It now checks that each
isolated parser case and the cached file index case runs. Running all
the workflow commands locally passed 75 cases with seven ignored.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.45 / 71.24 / 71.76 (+1.87% / +0.73%) | 1877.5 / 2084.4 / 2081.3 (+10.86% / −0.15%) | 870.7 / 927.9 / 923.8 (+6.09% / −0.44%) |
| xstate-main | 5.38 / 5.41 / 5.40 (+0.41% / −0.18%) | 223.9 / 218.7 / 218.6 (−2.34% / −0.02%) | 116.4 / 121.3 / 121.4 (+4.26% / +0.11%) |
| webpack | 9.16 / 9.30 / 9.25 (+0.95% / −0.54%) | 442.2 / 408.8 / 406.5 (−8.07% / −0.55%) | 143.5 / 156.5 / 151.8 (+5.78% / −3.02%) |
| mui-docs | 33.29 / 34.29 / 34.20 (+2.73% / −0.28%) | 1418.3 / 1200.8 / 1171.9 (−17.38% / −2.41%) | 1020.4 / 1052.1 / 1082.0 (+6.04% / +2.85%) |
| Compiler | 1.49 / 1.49 / 1.47 (−1.54% / −1.43%) | 73.7 / 73.9 / 74.0 (+0.47% / +0.16%) | 60.3 / 63.4 / 62.1 (+2.93% / −2.06%) |
| Compiler-Unions | 2.53 / 2.46 / 2.44 (−3.81% / −0.94%) | 78.6 / 78.8 / 78.7 (+0.17% / −0.10%) | 91.9 / 92.2 / 90.8 (−1.19% / −1.49%) |
| cal-diy | 27.23 / 27.42 / 27.36 (+0.47% / −0.23%) | 1545.5 / 1438.7 / 1448.6 (−6.27% / +0.69%) | 619.8 / 655.1 / 644.8 (+4.04% / −1.57%) |
| formbricks-web | 35.96 / 36.15 / 36.12 (+0.45% / −0.08%) | 1712.9 / 1654.7 / 1658.4 (−3.18% / +0.22%) | 704.8 / 751.9 / 749.8 (+6.38% / −0.27%) |
| supabase-studio | 39.85 / 40.32 / 40.23 (+0.96% / −0.21%) | 1417.8 / 1368.9 / 1370.9 (−3.31% / +0.15%) | 737.6 / 823.7 / 818.1 (+10.90% / −0.69%) |
| t3code-server | 30.20 / 30.73 / 30.62 (+1.39% / −0.37%) | 1415.4 / 1382.3 / 1381.1 (−2.42% / −0.08%) | 605.0 / 645.5 / 649.3 (+7.33% / +0.60%) |
| mikro-orm | 36.81 / 37.23 / 37.13 (+0.85% / −0.28%) | 1446.3 / 1402.0 / 1402.9 (−3.00% / +0.07%) | 572.7 / 611.8 / 608.2 (+6.20% / −0.60%) |
| next-packages-next | 15.18 / 15.31 / 15.23 (+0.35% / −0.50%) | 578.9 / 539.1 / 539.8 (−6.76% / +0.13%) | 228.0 / 241.1 / 238.1 (+4.42% / −1.23%) |
| next-root | 16.83 / 16.95 / 16.89 (+0.32% / −0.35%) | 435.7 / 446.2 / 446.4 (+2.46% / +0.04%) | 397.5 / 398.8 / 405.4 (+1.99% / +1.66%) |
| storybook | 8.62 / 8.76 / 8.75 (+1.42% / −0.14%) | 426.8 / 388.0 / 393.3 (−7.86% / +1.37%) | 170.3 / 173.4 / 172.3 (+1.17% / −0.68%) |
| nuxt | 8.79 / 8.76 / 8.74 (−0.57% / −0.21%) | 426.9 / 397.8 / 400.1 (−6.28% / +0.58%) | 188.5 / 199.6 / 196.1 (+4.08% / −1.73%) |
| playwright | 6.51 / 6.55 / 6.52 (+0.07% / −0.49%) | 410.5 / 379.5 / 378.6 (−7.77% / −0.24%) | 124.1 / 128.1 / 130.7 (+5.30% / +2.07%) |
| drizzle-orm | 1.54 / 1.50 / 1.50 (−2.41% / +0.05%) | 93.1 / 92.0 / 92.2 (−1.02% / +0.14%) | 46.9 / 46.7 / 46.3 (−1.14% / −0.74%) |
| typeorm | 6.86 / 6.91 / 6.87 (+0.02% / −0.58%) | 226.6 / 223.9 / 224.3 (−0.98% / +0.19%) | 172.7 / 178.1 / 179.2 (+3.72% / +0.58%) |
| date-fns | 3.12 / 2.87 / 2.87 (−8.20% / −0.09%) | 132.8 / 134.8 / 134.1 (+1.04% / −0.50%) | 138.5 / 122.6 / 123.6 (−10.80% / +0.77%) |
| opencode-core | 21.77 / 22.07 / 22.00 (+1.03% / −0.33%) | 1597.7 / 1530.0 / 1528.4 (−4.34% / −0.10%) | 784.6 / 826.6 / 834.5 (+6.36% / +0.95%) |
| lobehub | 154.89 / 157.20 / 155.69 (+0.51% / −0.96%) | 5723.7 / 5472.2 / 5514.2 (−3.66% / +0.77%) | 3902.5 / 4138.7 / 4129.8 (+5.83% / −0.21%) |
| sentry | 72.68 / 74.13 / 73.92 (+1.71% / −0.28%) | 1919.7 / 1960.9 / 1961.2 (+2.16% / +0.01%) | 1119.2 / 1156.0 / 1151.3 (+2.87% / −0.41%) |

## Looking up names and instantiating symbols

The resolver skips runs of the same 63 transparent ancestor kinds. Its
constant table uses the syntax kind as an index. It remembers the last
ancestor before a scope, including a root without a parent. The check
for a local declaration still runs at every scope.

An instantiated symbol now reads the immediate source's selected checker
flags and data owner from the same snapshot. A new symbol sets those flags
before publishing the record. The ordinary and shared constructors both
reject the three reserved layout bits. Reading an instantiation's target
and mapper also needs just one read of their containing pair. When a
lookup only needs a symbol's existing links it still assigns the symbol
ID, but leaves an absent slot empty. After a recursive type check it looks
up the current links again.

The default integration selection passed 491 cases with four ignored.
The shared graph and plain pointer selections passed 648 and 634 cases.
Strict-provenance Miri passed 17 symbol cases, including the two new
constructor cases. All 260 regressions passed and three compiler runs of
15,854 variants had their usual three, three and five known differences.
Linux, Windows and WebAssembly cross checks passed.

### Member table experiments

The [earlier immutable table experiment](#version-81-borrowed-allocations-scanning-and-emit)
missed two frequent sources of tables in a new count of guarded lookups.
Spreads accounted for 61% of 29.57 million hashed lookups on
supabase-studio. Only 3% of those spread probes hit. Object literals
accounted for 48% of 4.42 million on vscode.

I tried local member tables for spreads and widened objects, extended
them to regularized literals and instantiated members, then tried a
single outer handle to preserve the old consumer layout. Against the
same build without local tables, the nine-project medians for instructions,
RSS and elapsed time changed by +0.14%, +0.65%, +0.51% for the first,
+0.12%, +0.57%, +0.16% for the second and +0.10%, +0.27%, +0.00% for the
third. All 288 results matched. None of these representations landed.

### Emit comparison

I compared the previous build with the scoped resolver in a separate
release run. Both used Go's checker assignment, a warmup and six
alternating measurements per mode. Instructions use one checker. RSS
and elapsed time use the default count. The JavaScript, declaration and
map selections are the ones described [below](#transform-and-resolver-ownership).
Every file and diagnostic matched in all 56 runs. I also compared the
combined resolver and symbol build with Go in both checker modes.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| xstate-main | 7.70 / 7.68 (−0.24%) | 242.16 / 241.82 (−0.14%) | 188.58 / 187.72 (−0.45%) |
| webpack | 15.27 / 15.15 (−0.81%) | 482.29 / 482.48 (+0.04%) | 270.19 / 268.51 (−0.62%) |

### Two nine-project comparisons

On an M3 Max I rotated four release builds with debugging information
and stripping off. Each project had a warmup and two measured runs with
one checker for instructions, then a warmup and four default runs for
RSS and time. Exit status and output matched in both sets of 288 runs.

Before the emit changes, the combined resolver and symbol changes saved
0.28% instructions and 1.47% elapsed time at the median, with 0.02%
more peak RSS. I then compared the scoped emit build, that build with
the resolver walk, and the resolver with the symbol changes. The table
follows that order. Its percentages compare the third build with the
first two. The combined changes reduced instructions on eight of nine
projects and time on eight of nine. Median changes were −0.49%
instructions, +0.10% RSS and −1.07% time.

A fourth build also retained a typed member projection during property
walks and checked for empty index lists before looking up union
properties. It cost an extra 0.09% instructions at the median and
increased the supabase-studio count from 40.19 to 41.23 billion. I
left this out.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.26 / 71.28 / 71.76 (−0.69% / +0.68%) | 2083.7 / 2085.0 / 2081.6 (−0.10% / −0.16%) | 1036.6 / 1033.7 / 1025.4 (−1.07% / −0.79%) |
| xstate-main | 5.42 / 5.41 / 5.40 (−0.28% / −0.13%) | 218.7 / 218.9 / 218.9 (+0.10% / +0.04%) | 122.4 / 121.3 / 121.3 (−0.90% / −0.04%) |
| webpack | 9.30 / 9.24 / 9.24 (−0.65% / −0.09%) | 407.3 / 404.9 / 410.3 (+0.73% / +1.33%) | 168.2 / 157.1 / 161.8 (−3.79% / +3.00%) |
| Compiler | 1.49 / 1.47 / 1.47 (−1.42% / +0.01%) | 74.1 / 74.0 / 74.0 (−0.14% / −0.11%) | 61.4 / 61.1 / 61.3 (−0.16% / +0.31%) |
| Compiler-Unions | 2.46 / 2.44 / 2.44 (−0.79% / −0.01%) | 78.9 / 79.1 / 79.1 (+0.32% / −0.02%) | 92.1 / 91.1 / 90.7 (−1.57% / −0.42%) |
| supabase-studio | 40.28 / 40.19 / 40.19 (−0.21% / +0.00%) | 1364.3 / 1366.2 / 1364.4 (+0.01% / −0.13%) | 901.5 / 854.6 / 912.1 (+1.18% / +6.73%) |
| mikro-orm | 37.22 / 37.16 / 37.30 (+0.21% / +0.36%) | 1401.0 / 1408.0 / 1403.3 (+0.16% / −0.33%) | 626.1 / 624.6 / 622.5 (−0.59% / −0.34%) |
| drizzle-orm | 1.51 / 1.50 / 1.50 (−0.49% / −0.12%) | 92.3 / 92.3 / 92.1 (−0.16% / −0.14%) | 47.4 / 46.5 / 46.5 (−1.94% / +0.05%) |
| date-fns | 2.87 / 2.87 / 2.86 (−0.32% / −0.29%) | 134.6 / 134.9 / 135.2 (+0.48% / +0.24%) | 122.0 / 121.7 / 119.3 (−2.24% / −2.04%) |

## Transform and resolver ownership

The file's emitter owns its reference resolver and fallback name resolver.
All visitors of a file see the same checker links for synthesized JSX
imports and accessible symbol chains. A scope guard drops these maps and
their chain buffers after the transform. A nested transform gets empty
maps and restores the caller's maps even if it panics. Declaration
visibility and alias marks persist across files.

Entering an ambient scratch region no longer affected these graph
allocations. The region and all per-callback switches have been removed
from emit and declaration diagnostics. The file graph still owns
transformed syntax. TSRS_EMIT_MEM now reports the worker's file and
checker allocations. For example, emitting XState JavaScript, declarations
and both maps in a single checker measured 5,693,664 file bytes and
304,744 checker bytes during transform, then 528,864 file bytes in print.
Both old region counters had reported zero.

With the pinned Go compiler, outputs matched byte for byte across 993
XState files and 1,863 webpack files (JavaScript and maps on webpack).
Diagnostics and status matched as well. The JSX, emitter and declaration
emit oracle groups had 261 matches and seven cases without output. The
integration selection passed 167 cases. Three runs over 15,854 compiler
variants matched their known differences and 260 regressions passed.

## Immutable signature lists

A resolved member record now takes 16 bytes with compressed handles
(previously 24), 24 with native 64-bit pointers (previously 32), and
20 with 32-bit pointers (previously 32) outside shared graph mode.
It only allocates a signature record when there are calls, constructs
or indices. Publish the table before resolving aliases for the property
list. Replace the signature slice, its call count and the index infos
together. A single call can borrow its field directly for the owner's
lifetime. Replacing the published handle leaves earlier slices valid.

The table shows the prior layout, the immutable list without the
single-call case, and the final layout. From the first to the last
the medians changed by −0.12% in instructions, −0.12% in peak RSS and
+0.19% in elapsed time. Specializing the single call changed those
medians by +0.01%, −0.49% and −0.42% relative to the middle build.
This isolated comparison used the nine projects and release settings
of the parser comparison, with 288 matching invocations across four
builds. A fourth variant that only combined layout writes saved 0.04%
instructions but used 0.13% more peak RSS and 0.49% more time.

On the combined tree all 101 lifetime and trait probes in each pointer
mode behaved as expected. All 14 pointer integration cases passed Miri
with strict provenance. The default, shared graph and plain pointer
integration selections passed 663, 645 and 631 cases respectively, with
four ignored in the default selection. All 260 regressions passed. Three
compiler modes matched their known differences on 15,854 cases apiece.
The Linux, Windows and WebAssembly cross checks passed.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.35 / 72.22 / 72.29 (−0.08% / +0.10%) | 2083.3 / 2095.5 / 2080.8 (−0.12% / −0.70%) | 992.6 / 968.9 / 980.7 (−1.20% / +1.22%) |
| xstate-main | 5.47 / 5.45 / 5.46 (−0.27% / +0.04%) | 220.3 / 220.0 / 218.9 (−0.63% / −0.49%) | 119.8 / 119.9 / 119.1 (−0.55% / −0.61%) |
| webpack | 9.43 / 9.42 / 9.41 (−0.19% / −0.10%) | 408.3 / 412.3 / 410.8 (+0.63% / −0.35%) | 147.1 / 149.0 / 146.9 (−0.11% / −1.38%) |
| Compiler | 1.51 / 1.52 / 1.51 (−0.12% / −0.26%) | 74.3 / 74.7 / 74.2 (−0.18% / −0.68%) | 62.3 / 63.2 / 63.9 (+2.48% / +1.14%) |
| Compiler-Unions | 2.49 / 2.49 / 2.49 (−0.05% / +0.01%) | 79.3 / 79.3 / 79.4 (+0.11% / +0.06%) | 91.4 / 94.0 / 93.4 (+2.18% / −0.58%) |
| supabase-studio | 40.62 / 40.56 / 40.58 (−0.10% / +0.04%) | 1373.6 / 1376.0 / 1368.9 (−0.34% / −0.52%) | 833.3 / 832.9 / 841.2 (+0.95% / +0.99%) |
| mikro-orm | 37.59 / 37.69 / 37.53 (−0.16% / −0.44%) | 1405.3 / 1409.8 / 1388.1 (−1.22% / −1.54%) | 605.0 / 602.2 / 616.1 (+1.84% / +2.30%) |
| drizzle-orm | 1.51 / 1.51 / 1.51 (+0.39% / +0.46%) | 92.1 / 92.1 / 92.2 (+0.03% / +0.03%) | 47.0 / 47.3 / 47.1 (+0.19% / −0.42%) |
| date-fns | 2.87 / 2.87 / 2.86 (−0.46% / −0.36%) | 134.6 / 134.6 / 135.0 (+0.23% / +0.24%) | 123.0 / 124.2 / 123.2 (+0.13% / −0.86%) |

## Checking syntax and typed reference targets

The checker tests whether a diagnostic is possible before walking from a
declaration to its file. Generated-name checks read the name once. They
use the containing file when testing the output module format. Tuple
and mapped-type checks use the immutable payload tags. Debug builds
compare those two decisions with the original flag checks.

The comparison starts with the symbol snapshot and crate safety changes.
Postponing the grammar lookups alone changed median instructions by less
than 0.01%. Adding the name checks saved 0.07% and saved 0.23% time
relative to that build. The tags saved a further 0.18% instructions and
0.20% peak RSS, with a 1.09% increase in elapsed time. The table compares
the first and last of those four builds. Median instructions fell 0.34%,
peak RSS fell 0.15% and time rose 0.71%. Output and status agreed on
all 288 invocations using the parser screen's workload and sampling.

With debug assertions enabled, all 22 catalog projects produced the
original single-checker output and exit status. The compiler suites in
checked, forced lazy and fast mode matched the known differences on
15,854 variants each. All 260 regressions passed. Integration runs
passed 431 cases with four ignored.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.44 / 71.74 (+0.42%) | 2087.0 / 2084.0 (−0.15%) | 1105.9 / 1125.0 (+1.72%) |
| xstate-main | 5.45 / 5.43 (−0.34%) | 218.9 / 219.5 (+0.30%) | 130.5 / 130.6 (+0.09%) |
| webpack | 9.36 / 9.31 (−0.56%) | 408.4 / 409.1 (+0.18%) | 169.5 / 175.6 (+3.62%) |
| Compiler | 1.50 / 1.49 (−0.45%) | 73.9 / 73.8 (−0.19%) | 61.6 / 60.6 (−1.62%) |
| Compiler-Unions | 2.47 / 2.46 (−0.43%) | 79.0 / 78.5 (−0.53%) | 91.4 / 89.4 (−2.15%) |
| supabase-studio | 40.48 / 40.37 (−0.25%) | 1367.5 / 1373.0 (+0.40%) | 891.9 / 905.9 (+1.58%) |
| mikro-orm | 37.43 / 37.29 (−0.36%) | 1389.0 / 1403.8 (+1.06%) | 710.3 / 669.7 (−5.72%) |
| drizzle-orm | 1.50 / 1.51 (+0.55%) | 92.3 / 92.1 (−0.20%) | 45.8 / 46.2 (+0.87%) |
| date-fns | 2.85 / 2.84 (−0.22%) | 135.2 / 134.0 (−0.90%) | 115.7 / 116.5 (+0.71%) |

## Reading the symbol link with the payload

A checked payload lookup can now return the link that supplied its
discriminant. Instantiated symbols follow that link to the ordinary owner
before reading its declaration storage. Value-declaration queries use
the corresponding link from the same read. This saves a second synchronized
read of the record. The allocator's safety review moved with the projection.
The AST fixtures now keep computed table keys in the file graph.

The two builds below are the last two in the parser comparison. On the
same nine projects, median retired instructions fell 0.27%, peak RSS
fell 0.01% and elapsed time fell 0.71%. All 453 default, 662 shared-graph
and 648 plain-pointer integration cases passed. The three compiler runs
had the same three, three and five known differences as the parser run.
All 260 regressions passed. Strict-provenance Miri passed 18 symbol and
table cases. The exhaustive index growth case ran in the ordinary suites.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.24 / 72.47 (+0.33%) | 2089.1 / 2088.8 (−0.01%) | 933.5 / 927.2 (−0.67%) |
| xstate-main | 5.45 / 5.45 (−0.09%) | 219.9 / 219.3 (−0.29%) | 119.5 / 118.6 (−0.71%) |
| webpack | 9.40 / 9.36 (−0.43%) | 411.1 / 408.8 (−0.57%) | 145.4 / 143.2 (−1.52%) |
| Compiler | 1.51 / 1.50 (−0.34%) | 74.1 / 74.3 (+0.28%) | 60.8 / 61.7 (+1.55%) |
| Compiler-Unions | 2.49 / 2.47 (−0.71%) | 78.9 / 79.3 (+0.52%) | 92.2 / 92.9 (+0.81%) |
| supabase-studio | 40.55 / 40.44 (−0.27%) | 1373.9 / 1377.1 (+0.23%) | 849.7 / 835.4 (−1.68%) |
| mikro-orm | 37.73 / 37.60 (−0.35%) | 1401.9 / 1386.6 (−1.09%) | 648.3 / 635.6 (−1.96%) |
| drizzle-orm | 1.50 / 1.50 (+0.27%) | 92.1 / 92.2 (+0.13%) | 46.5 / 45.9 (−1.27%) |
| date-fns | 2.86 / 2.86 (+0.14%) | 135.0 / 134.8 (−0.12%) | 117.8 / 118.1 (+0.24%) |

## Typed parser construction

The generator now emits parser constructors for 18 common shapes.
The parser takes the pending error flag once and provides the final
range and context flags when allocating a node. The allocation returns
the typed payload and its header together. That lets the parser install
the immediate child links directly through the concrete visitor. The
general factories still support transforms and emit. Regeneration in
the pinned checkout reproduced the checked-in AST.

The table compares the scoped worker, a build with the UTF-8 changes
and generated constructors, and that build using the original payload
borrow. The first two changes together reduced median instructions by
0.11%. Using the borrow saved a further 0.12%, with a decrease in all
nine projects. From first to last, median instructions fell 0.25% and
time fell 0.65%. Peak RSS rose 0.21%. In a separate comparison with
the UTF-8 changes held constant, the constructors alone saved 0.16%
instructions and 0.02% RSS.

Each mode had a warmup, then two single-checker instruction samples or
four default-checker memory and time samples per build. All four
builds had the same output and exit status in 288 invocations.
Percentages compare the last build with each earlier one. The
integration suites passed 453 cases. Checked, forced lazy and fast
runs each covered 15,854 variants with three, three and five known
differences. All 260 regressions passed with poisoning and shared checks.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.37 / 72.78 / 72.24 (−0.19% / −0.75%) | 2084.8 / 2087.1 / 2089.1 (+0.21% / +0.10%) | 914.7 / 937.4 / 933.5 (+2.05% / −0.42%) |
| xstate-main | 5.47 / 5.55 / 5.45 (−0.42% / −1.83%) | 219.4 / 220.1 / 219.9 (+0.26% / −0.07%) | 121.0 / 119.6 / 119.5 (−1.26% / −0.11%) |
| webpack | 9.43 / 9.41 / 9.40 (−0.25% / −0.11%) | 404.6 / 409.4 / 411.1 (+1.62% / +0.41%) | 153.7 / 142.2 / 145.4 (−5.42% / +2.25%) |
| Compiler | 1.52 / 1.51 / 1.51 (−0.45% / −0.12%) | 74.0 / 74.2 / 74.1 (+0.13% / −0.19%) | 63.0 / 60.6 / 60.8 (−3.56% / +0.27%) |
| Compiler-Unions | 2.49 / 2.49 / 2.49 (−0.18% / −0.12%) | 78.9 / 79.1 / 78.9 (−0.02% / −0.28%) | 92.6 / 90.6 / 92.2 (−0.43% / +1.73%) |
| supabase-studio | 40.63 / 40.58 / 40.55 (−0.18% / −0.07%) | 1373.7 / 1374.9 / 1373.9 (+0.02% / −0.07%) | 875.7 / 855.9 / 849.7 (−2.97% / −0.72%) |
| mikro-orm | 37.75 / 37.74 / 37.73 (−0.05% / −0.02%) | 1392.5 / 1388.7 / 1401.9 (+0.67% / +0.94%) | 639.9 / 630.5 / 648.3 (+1.32% / +2.83%) |
| drizzle-orm | 1.50 / 1.50 / 1.50 (−0.26% / −0.10%) | 92.1 / 92.1 / 92.1 (−0.05% / +0.03%) | 45.5 / 46.6 / 46.5 (+2.20% / −0.19%) |
| date-fns | 2.88 / 2.86 / 2.86 (−0.66% / −0.12%) | 134.6 / 134.2 / 135.0 (+0.29% / +0.55%) | 118.5 / 117.0 / 117.8 (−0.65% / +0.66%) |

## Crate boundaries and native calls

All 38 libraries and all three binary roots under `crates/` set a Rust
safety lint. The 31 libraries without native or allocator code and both
tooling binaries forbid unsafe code. The seven mixed libraries and the
CLI binary deny it and name the allocator modules and native interfaces
where it is expected. The source check requires a review after adding an
inventory entry. Its self-check no longer assumes more than 300 sites.
There are 118 reviewed entries, 32 in allocator and pointer internals and
86 at library or platform boundaries. The inventory counts source sites,
not the implementations of dependencies or macro expansions.

Unix memory accounting and the reservation now share a cached
[page size](https://docs.rs/rustix/1.1.6/rustix/param/fn.page_size.html).
The Linux reporter and retirement heuristic also share the resident page
reader. The parent watchdog uses the
[process existence check](https://docs.rs/rustix/1.1.6/rustix/process/fn.test_kill_process.html)
and still treats a permission error as a live parent. A local stdio run
stayed active with a live parent and cancelled after a child used as its
parent ID exited.

The core, CLI, API transport, execute and VFS integration runs passed 598
cases. Both strict Clippy runs, source checks and script checks passed.
Linux, Windows and WebAssembly cross-checks denied warnings. The Windows
CLI was type-checked with the system allocator and without building the
native mimalloc library. These were compile checks on macOS.

## Owned UTF-8 conversion

The standard library now validates an owned buffer and takes it over in
one operation. Lossy decoding still recovers the original bytes on the
error path. Borrowed decoding keeps its SIMD validator. The UTF-8 module
forbids unsafe code. The range allocator also uses safe pointer arithmetic
after finding a chunk. Of 124 remaining sites in the inventory, 32 are
allocator and pointer internals and 92 are platform or library boundaries.
The checker statistics change removed the last three ordering entries in
the program module.

The comparison isolates these two core changes on the union-tail build.
The nine-project screen used a warmup, two single-checker and four
default-checker samples for each of four builds. The median instruction
count increased 0.09%, RSS increased 0.08% and time decreased 1.04%.
All 350 core, scanner and VFS integration cases passed.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.71 / 71.81 (+0.15%) | 2084.5 / 2084.0 (−0.03%) | 911.2 / 901.8 (−1.04%) |
| xstate-main | 5.46 / 5.46 (+0.14%) | 219.7 / 220.4 (+0.32%) | 119.6 / 121.9 (+1.96%) |
| webpack | 9.41 / 9.42 (+0.08%) | 417.9 / 413.6 (−1.02%) | 147.2 / 151.2 (+2.70%) |
| Compiler | 1.51 / 1.52 (+0.08%) | 73.9 / 74.1 (+0.33%) | 63.7 / 62.2 (−2.39%) |
| Compiler-Unions | 2.49 / 2.49 (+0.09%) | 79.2 / 79.4 (+0.16%) | 92.5 / 91.5 (−1.02%) |
| supabase-studio | 40.56 / 40.60 (+0.08%) | 1384.1 / 1385.2 (+0.08%) | 849.0 / 835.3 (−1.60%) |
| mikro-orm | 37.57 / 37.76 (+0.51%) | 1389.3 / 1395.4 (+0.44%) | 625.1 / 606.9 (−2.91%) |
| drizzle-orm | 1.50 / 1.51 (+0.34%) | 92.1 / 92.1 (+0.00%) | 45.6 / 45.5 (−0.27%) |
| date-fns | 2.86 / 2.86 (−0.09%) | 134.3 / 134.1 (−0.14%) | 128.6 / 124.3 (−3.34%) |

## Private checker graphs for no-emit workers

The compiler and project pools now share one owner for the semantic
records of a worker. A no-emit worker that allows recycling or checker
regions uses its private checker for both the globals and the first file
batch. It hands back diagnostics, statistics and census data before
dropping the graph. Later callback queries have a scoped checker. A
direct handle can still return program-lifetime records and therefore
keeps its checker. Shared seeds and declaration emit retain their
existing ownership.

The ownership case checks that the program's checker graph does not
grow on a diagnostic batch or callback. It reads the diagnostics after
teardown and then requests a direct handle. Initializing the replacement
used to change this case's totals from 87 types and 25 symbols to 164
and 31. The pool now accounts for initialization once without changing
the checker's IDs. Asking for statistics no longer creates a replacement.

Both checked and fast runs covered 15,854 variants at the pinned
reference, with three and five known differences respectively. All 260
regression cases passed with poisoning and shared checks. Seven targeted
CLI cases passed. The compiler, project, language service, LSP and API
suites passed 683 cases with four ignored. The shared-graph and
plain-pointer configurations passed 644 and 630 cases respectively.
An unchanged incremental build checked no files and
a warm edit checked two files and reported TS2322 and TS2362.

### No-emit comparison

The two columns per metric show the union-tail build and the new worker
on the same release settings. I rotated the four builds in balanced order
with one warmup in each mode, two single-checker instruction samples and
four default-checker RSS and time samples per project. Outputs and exit
status matched across all 288 runs. At the median the worker used 0.14%
more instructions, 0.17% less peak memory and 0.15% more time. This
change bounds the lifetime of semantic records. The program still owns
syntax and binder records.

I also tried increasing the initial link-group capacity limit from 16
to 32 and doubling the smaller capacities. That saved 0.04% instructions
against the new worker but cost 0.19% peak RSS and 0.50% time. Using
64 slots per group with that growth policy saved 0.05% instructions
and cost 0.60% peak RSS and 0.55% time. Both variants were discarded.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.24 / 72.37 (+0.18%) | 2083.7 / 2092.3 (+0.42%) | 908.0 / 895.4 (−1.39%) |
| xstate-main | 5.45 / 5.47 (+0.29%) | 220.0 / 219.6 (−0.17%) | 121.0 / 122.5 (+1.21%) |
| webpack | 9.41 / 9.43 (+0.20%) | 414.0 / 409.3 (−1.15%) | 142.1 / 145.3 (+2.25%) |
| Compiler | 1.51 / 1.52 (+0.20%) | 74.1 / 74.3 (+0.19%) | 60.6 / 59.2 (−2.41%) |
| Compiler-Unions | 2.49 / 2.49 (+0.06%) | 79.2 / 78.8 (−0.48%) | 92.4 / 89.7 (−2.91%) |
| supabase-studio | 40.55 / 40.58 (+0.08%) | 1383.9 / 1374.9 (−0.65%) | 835.0 / 836.3 (+0.15%) |
| mikro-orm | 37.57 / 37.59 (+0.04%) | 1384.4 / 1379.3 (−0.37%) | 605.5 / 608.5 (+0.49%) |
| drizzle-orm | 1.51 / 1.51 (+0.14%) | 92.1 / 92.2 (+0.08%) | 47.4 / 47.5 (+0.18%) |
| date-fns | 2.88 / 2.87 (−0.43%) | 134.0 / 134.7 (+0.54%) | 123.5 / 123.0 (−0.42%) |

## macOS watcher ownership

A running stream owns the callback passed to CoreServices. The single
stream destructor stops and invalidates delivery, drains the serial
queue and releases the stream while the callback is still alive. The
last callback owner releases the queue, including on setup failure.
Only a non-null CoreFoundation result can acquire a destructor. The
classifier receives the flags and event IDs as borrowed slices.

This follows the [FSEvents lifecycle](https://developer.apple.com/library/archive/documentation/Darwin/Conceptual/FSEvents_ProgGuide/UsingtheFSEventsFramework/UsingtheFSEventsFramework.html)
and the pinned Go backend's queue drain. The stream and queue handles
remain opaque pointers. No compiler allocation uses those handles.
The inventory has 126 sites. The two remaining manual thread-safety
implementations are for the packed slice.

The root replacement case verifies that the old callback is released
even if its slot is kept alive. Running an all-core write storm and the
write-settling deadline in separate processes at the same time failed
the deadline on three of three runs of both the previous and new
watcher. The parent now serializes the isolated cases, preserving the
write count, CPU load and deadlines. The final three normal runs passed
all 57 cases each. The 10,000-file load case also exhibited native
event loss on its own on both builds. Neither a priority increase nor
an ASCII conversion shortcut fixed that. Both experiments were dropped.

## Union and intersection cache ownership

A checker now publishes a union or intersection's optional rare data
and its discriminant in one initialized word. A size check keeps the
compressed representation at eight bytes. The existing typed borrow
preserves pointer provenance on plain-pointer targets. Both variants
use the same typed cache. An earlier prototype used a custom tagged
link and increased the plain-pointer size. Reusing the shared record
abstraction keeps the plain layout unchanged.

The nine-project comparison used the cursor prototype as the control.
The candidate also included the final UTF-8 error handling. Each project
had a warmup per mode, two single-checker instruction samples and four default
checker RSS and time samples in balanced order. All 288 invocations
matched on output and exit status. Median instructions fell 0.16% and
peak RSS fell 0.34%, each improving on eight projects. Median elapsed
time rose 0.13%. Each pointer configuration and the shared graph passed
all 40 checker cases, including the independent-tail case. Linux and
WebAssembly builds also passed.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.82 / 71.77 (−0.08%) | 2093.3 / 2085.9 (−0.35%) | 920.9 / 910.4 (−1.14%) |
| xstate-main | 5.47 / 5.46 (−0.20%) | 220.7 / 220.0 (−0.34%) | 120.2 / 120.4 (+0.13%) |
| webpack | 9.41 / 9.41 (−0.06%) | 418.2 / 417.6 (−0.13%) | 146.9 / 151.9 (+3.38%) |
| Compiler | 1.52 / 1.51 (−0.16%) | 74.2 / 73.8 (−0.57%) | 63.6 / 63.6 (+0.04%) |
| Compiler-Unions | 2.50 / 2.50 (−0.06%) | 79.0 / 78.7 (−0.41%) | 94.4 / 93.3 (−1.21%) |
| supabase-studio | 40.65 / 41.13 (+1.17%) | 1390.6 / 1384.8 (−0.42%) | 831.0 / 839.4 (+1.01%) |
| mikro-orm | 37.72 / 37.57 (−0.41%) | 1417.7 / 1415.7 (−0.15%) | 622.0 / 637.0 (+2.41%) |
| drizzle-orm | 1.51 / 1.50 (−0.30%) | 92.3 / 92.2 (−0.14%) | 44.6 / 45.6 (+2.31%) |
| date-fns | 2.86 / 2.85 (−0.18%) | 133.9 / 135.1 (+0.92%) | 117.3 / 115.6 (−1.45%) |

## Checking compressed handles

The arena reserves offset zero for a missing handle. Its constructor now
checks that niche in release builds too. This removes the unchecked
`NonZeroU32` conversion. The existing chunk bounds and alignment rules
still apply. The source inventory counts 130 remaining sites.

The nine-project run compared the allocation cursor prototype above
with the checked handle and the final UTF-8 error path. Each mode had
a warmup, then two single-checker instruction runs and four default
checker runs for RSS and elapsed time. The four builds ran in balanced
order with the same release settings. Output and status matched on all
288 invocations. Median changes were −0.06% instructions, −0.15% peak RSS
and +0.06% elapsed time. The run does not establish a speedup. Core passed
235 default, 225 plain and 239 shared cases, and the Linux and WebAssembly
cross-checks passed.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.29 / 72.42 (+0.17%) | 2087.5 / 2089.4 (+0.09%) | 1066.3 / 1013.2 (−4.98%) |
| xstate-main | 5.46 / 5.47 (+0.22%) | 220.5 / 220.6 (+0.05%) | 121.6 / 121.7 (+0.06%) |
| webpack | 9.42 / 9.43 (+0.12%) | 417.3 / 415.8 (−0.38%) | 159.5 / 160.7 (+0.73%) |
| Compiler | 1.52 / 1.51 (−0.37%) | 74.1 / 74.0 (−0.21%) | 61.8 / 63.1 (+2.18%) |
| Compiler-Unions | 2.49 / 2.49 (+0.15%) | 79.2 / 79.1 (−0.15%) | 91.9 / 91.2 (−0.70%) |
| supabase-studio | 41.14 / 40.60 (−1.31%) | 1390.1 / 1388.0 (−0.16%) | 846.3 / 844.1 (−0.27%) |
| mikro-orm | 38.05 / 37.91 (−0.36%) | 1399.9 / 1416.4 (+1.18%) | 630.8 / 636.1 (+0.84%) |
| drizzle-orm | 1.51 / 1.50 (−0.08%) | 92.2 / 92.1 (−0.11%) | 45.0 / 45.0 (−0.10%) |
| date-fns | 2.85 / 2.85 (−0.06%) | 134.3 / 134.1 (−0.16%) | 122.5 / 122.9 (+0.35%) |

## Allocation cursor and owned UTF-8 decoding

The cursor computes aligned addresses within the current chunk. It
checks for overflow when plain pointers can reach the high half of the
address space. Compressed chunks check their upper bound once at setup.
This removes two unchecked pointer operations. A moved vector releases
its original buffer through ordinary drop. The virtual filesystem now
reuses the core UTF-8 validator and no longer scans a Rust string to
decide whether it is a valid UTF-8 path.

I compared the shared arena build with these changes on nine projects.
Each mode had a warmup and four measured runs. All four builds ran in
balanced order on the same M3 Max, using the release settings and counters
described under the grouped store. Instructions use a single checker,
RSS and elapsed time the default checker count. Across the 360 runs the
output and status matched. The allocator and decoder changed medians by
−0.07% instructions, +0.16% peak RSS and −0.17% elapsed time. The measured
prototype used the strict decoder's error before replacing malformed
bytes. The final path skips that extra scan on invalid input.

The three core integration runs passed 235, 225 and 239 cases in default,
plain and shared modes. The filesystem passed 97 cases in each mode.
Strict-provenance Miri passed the 58 arena and pointer cases with the
same slab exception described below. Linux and WebAssembly cross-checks
passed.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.89 / 71.83 (−0.08%) | 2088.9 / 2085.6 (−0.16%) | 902.1 / 900.6 (−0.17%) |
| xstate-main | 5.47 / 5.47 (−0.07%) | 220.4 / 220.7 (+0.16%) | 121.5 / 121.0 (−0.44%) |
| webpack | 9.42 / 9.41 (−0.11%) | 413.6 / 417.9 (+1.04%) | 150.1 / 150.2 (+0.09%) |
| Compiler | 1.51 / 1.52 (+0.20%) | 74.3 / 74.3 (+0.09%) | 64.5 / 64.2 (−0.44%) |
| Compiler-Unions | 2.50 / 2.49 (−0.27%) | 79.1 / 79.3 (+0.21%) | 90.9 / 90.8 (−0.08%) |
| supabase-studio | 40.59 / 40.58 (−0.04%) | 1386.1 / 1390.1 (+0.29%) | 835.4 / 829.0 (−0.77%) |
| mikro-orm | 37.76 / 37.74 (−0.05%) | 1409.9 / 1422.3 (+0.88%) | 619.5 / 625.0 (+0.89%) |
| drizzle-orm | 1.51 / 1.51 (−0.07%) | 92.2 / 92.3 (+0.11%) | 46.0 / 46.0 (+0.07%) |
| date-fns | 2.87 / 2.87 (−0.16%) | 134.4 / 134.3 (−0.08%) | 115.7 / 114.7 (−0.87%) |

## Project checker ownership

All 28 language service acquisitions now borrow a checker in a callback.
The callback is generic over the semantic lifetime. A pooled query or
diagnostics checker owns its private graph, which can survive several
requests for the same project. The pool releases the graph on cancellation,
idle disposal or project teardown. A query that unwinds still returns its
slot. The program owns the resulting diagnostics and the files they refer
to. Global diagnostics are read before taking the pool mutex.

A direct client may hold types past a request. Its checkout replaces a
callback-only checker with a checker that borrows the program's storage.
The persistent API checker uses program storage from the start. Direct
handles retain their scratch-region and lease protocol.

Two project integration cases check that temporary checkers allocate
outside the session checker graph. After reuse and cancellation the
session graph had the same used bytes as before either query, with no
parked checker regions. The diagnostic codes were still readable after
the checker had gone away. The checks measure ownership and leave process
memory outside their scope.

The pinned Go fourslash suite passed 4,243 cases with 408 skipped. The
Node API suite passed 1,178 with four skips and two todos. Three existing
soft differences remained in profiling and oversized transport frames.

## Sharing scratch regions

A worker's private graph owns its allocation state directly. A shared
region lends out that state under a mutex for the duration of a cursor
or reuse-bin operation. Nested region scopes can still allocate. The
longer-lived ownership guard continues to order scopes on different
threads. No worker retains a reference to another worker's bin. Atomic
pointers preserve provenance on handoff, and the compiler now derives
both thread-safety traits of the region.

Both handle modes passed 94 lifetime and trait checks. The plain-pointer
core arena cases also ran under Miri with strict provenance. The slab
handoff test needs the repository's leak-check exemption for the retained
1 MiB plain-pointer slab. The worker RSS test requires a native process.

### Nine-project comparison

Left to right, the grouped store above and the same build with shared
regions. The machine, counters, release settings and checker counts
match the catalog run below. Each mode had a warmup, then two
single-checker runs or three default-checker runs in rotating order.
The median change was −0.11% instructions (lower on eight projects),
+0.18% peak RSS and +0.59% elapsed time. All 189 invocations across
three builds agreed on output and status.

I also tried publishing a single symbol entry outside its map guard
with a tag check on lookup. It cost 0.29% more instructions, 0.40%
more peak RSS and 0.24% more elapsed time versus the grouped store.
I left it out. Two worker lookup experiments added 0.29% and 0.20%
instructions respectively. Packing common node spans and flags into
a smaller header reduced RSS on all nine projects by a median 2.85%
but added 2.58% instructions. Replacing the flags search with a
multiplicative index still cost 2.21% instructions for a 2.57% RSS
reduction. Neither header layout is enabled.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.95 / 71.93 (−0.03%) | 2085.5 / 2085.4 (−0.01%) | 905.0 / 910.3 (+0.59%) |
| xstate-main | 5.48 / 5.48 (−0.06%) | 220.7 / 220.8 (+0.04%) | 119.5 / 121.1 (+1.32%) |
| webpack | 9.44 / 9.42 (−0.22%) | 416.4 / 419.3 (+0.70%) | 144.0 / 145.8 (+1.20%) |
| Compiler | 1.52 / 1.51 (−0.25%) | 74.0 / 74.0 (−0.02%) | 59.8 / 61.6 (+3.04%) |
| Compiler-Unions | 2.49 / 2.49 (−0.11%) | 78.8 / 78.9 (+0.18%) | 91.4 / 91.3 (−0.10%) |
| supabase-studio | 40.66 / 40.62 (−0.10%) | 1392.1 / 1396.2 (+0.29%) | 919.0 / 923.3 (+0.46%) |
| mikro-orm | 37.98 / 37.75 (−0.60%) | 1404.1 / 1424.9 (+1.48%) | 614.5 / 613.0 (−0.24%) |
| drizzle-orm | 1.51 / 1.51 (+0.12%) | 92.1 / 92.3 (+0.19%) | 45.4 / 45.0 (−1.02%) |
| date-fns | 2.88 / 2.86 (−0.49%) | 134.0 / 134.1 (+0.08%) | 115.4 / 116.8 (+1.16%) |

## Auto-import extraction

An index update borrows the configuration and files. Its project checker
pool, second pass over ambient modules and individual package extractions
each own their temporary checker records. Only the exported data survives
the extraction. Parsed files and symbols still belong to the session.

In the unsaved-export integration case, rebuilding the index at
`c0363753b` grew the calling thread's session checker storage from 6,256
to 12,512 bytes. With separate ownership the second build left that
storage unchanged and the new export appeared in the project bucket.
This measures used bytes in that graph. It excludes allocator overhead,
other graphs and the process working set.

## Grouping node and symbol links by ID

Each group of 128 IDs keeps its initialized values together. A byte per
ID selects a slot, with 255 denoting a missing key. A late insertion
cannot outgrow that encoding even if millions of other keys arrived
in between. Each copy owns its values and accounts for their new
capacity. Ordinary node IDs and block IDs keep distinct storage.

A nine-project comparison against the same parser build used two
different group layouts. With 128 byte-indexed slots, median instructions
fell 0.20%, peak RSS fell 0.88%, and elapsed time rose 0.02%. A 64-slot
bitmap and rank lookup used 0.25% more instructions despite a 0.71% RSS
reduction. The byte index was also simpler to update.

### Catalog results with the grouped store

I compared the original compiler (`9cb24ea7c20d`), the migrated compiler
with smaller signatures and value links, and that same build with the
grouped store. Both candidates used the `04dc96e1b` tree plus those
layout changes. The measured CLI mode does not use the subsequent watch
change. The columns show those three builds in order. The two percentages
compare the last build with the first and second respectively.

Each mode had a warmup followed by three single-checker runs for
instructions and six default-checker runs for peak RSS and elapsed time.
I rotated the build order on the Apple M3 Max and collected counters
with `/usr/bin/time -l` on release binaries with debug symbols and no
stripping. The exit status and compiler output matched across all
726 invocations.

Adding the grouped store reduced instructions and peak RSS on 19 of 22
projects each. The median changes were −0.20%, −0.84% and −0.08% for
instructions, peak RSS and elapsed time. The combined changes still
used 1.94% more instructions and 4.88% more time at the median than
the original compiler, while peak RSS fell 1.30%. VS Code retained a
10.87% peak RSS increase. Supabase Studio had the largest elapsed time
increase at 11.96%.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.27 / 73.13 / 71.97 (+2.43% / −1.59%) | 1880.6 / 2118.0 / 2085.0 (+10.87% / −1.56%) | 1037.7 / 1099.2 / 1099.1 (+5.92% / −0.01%) |
| xstate-main | 5.38 / 5.50 / 5.48 (+1.95% / −0.27%) | 223.7 / 222.5 / 220.4 (−1.45% / −0.92%) | 123.8 / 128.9 / 129.8 (+4.89% / +0.74%) |
| webpack | 9.16 / 9.45 / 9.44 (+3.11% / −0.08%) | 440.0 / 423.1 / 416.7 (−5.28% / −1.51%) | 171.3 / 178.0 / 171.8 (+0.27% / −3.53%) |
| mui-docs | 33.27 / 34.82 / 34.72 (+4.34% / −0.29%) | 1418.7 / 1383.8 / 1379.3 (−2.77% / −0.32%) | 1275.2 / 1367.9 / 1120.5 (−12.13% / −18.08%) |
| Compiler | 1.50 / 1.52 / 1.52 (+1.35% / +0.04%) | 73.6 / 74.8 / 73.9 (+0.45% / −1.19%) | 61.1 / 62.1 / 63.6 (+4.06% / +2.42%) |
| Compiler-Unions | 2.53 / 2.51 / 2.50 (−1.42% / −0.45%) | 78.6 / 79.5 / 79.0 (+0.50% / −0.63%) | 90.3 / 93.0 / 94.7 (+4.87% / +1.86%) |
| cal-diy | 27.22 / 27.81 / 27.64 (+1.58% / −0.58%) | 1540.2 / 1516.6 / 1484.3 (−3.63% / −2.13%) | 672.6 / 708.6 / 710.6 (+5.65% / +0.28%) |
| formbricks-web | 35.96 / 36.56 / 36.52 (+1.54% / −0.13%) | 1712.5 / 1723.1 / 1713.5 (+0.06% / −0.56%) | 721.6 / 762.6 / 767.7 (+6.38% / +0.66%) |
| supabase-studio | 39.99 / 40.81 / 40.76 (+1.93% / −0.12%) | 1419.5 / 1401.4 / 1384.5 (−2.47% / −1.21%) | 756.9 / 845.1 / 847.5 (+11.96% / +0.28%) |
| t3code-server | 30.22 / 31.24 / 31.07 (+2.84% / −0.53%) | 1416.7 / 1428.9 / 1418.2 (+0.11% / −0.74%) | 637.1 / 671.7 / 676.7 (+6.23% / +0.75%) |
| mikro-orm | 37.15 / 37.95 / 38.14 (+2.67% / +0.49%) | 1428.0 / 1423.1 / 1415.4 (−0.88% / −0.54%) | 569.9 / 608.0 / 599.6 (+5.22% / −1.38%) |
| next-packages-next | 15.20 / 15.55 / 15.52 (+2.06% / −0.22%) | 578.8 / 557.0 / 553.2 (−4.44% / −0.68%) | 224.3 / 240.6 / 241.8 (+7.77% / +0.51%) |
| next-root | 16.81 / 17.11 / 17.09 (+1.67% / −0.13%) | 439.0 / 458.3 / 453.4 (+3.28% / −1.06%) | 386.8 / 390.9 / 388.2 (+0.37% / −0.69%) |
| storybook | 8.61 / 8.86 / 8.85 (+2.82% / −0.07%) | 428.1 / 412.0 / 406.4 (−5.07% / −1.37%) | 166.8 / 172.9 / 171.7 (+2.93% / −0.70%) |
| nuxt | 8.79 / 8.85 / 8.84 (+0.53% / −0.19%) | 425.4 / 408.9 / 409.9 (−3.63% / +0.24%) | 190.3 / 193.3 / 198.9 (+4.53% / +2.92%) |
| playwright | 6.52 / 6.64 / 6.62 (+1.59% / −0.26%) | 404.6 / 390.6 / 390.7 (−3.43% / +0.02%) | 121.2 / 128.0 / 127.7 (+5.40% / −0.24%) |
| drizzle-orm | 1.55 / 1.51 / 1.51 (−2.75% / −0.40%) | 93.2 / 92.0 / 92.1 (−1.15% / +0.09%) | 44.6 / 46.7 / 46.2 (+3.65% / −1.01%) |
| typeorm | 6.86 / 6.96 / 6.95 (+1.30% / −0.11%) | 226.5 / 228.0 / 225.7 (−0.36% / −1.01%) | 172.3 / 176.1 / 173.2 (+0.51% / −1.66%) |
| date-fns | 3.13 / 2.87 / 2.87 (−8.26% / +0.16%) | 133.5 / 134.3 / 134.1 (+0.45% / −0.10%) | 133.3 / 117.5 / 116.8 (−12.42% / −0.63%) |
| opencode-core | 21.79 / 22.39 / 22.30 (+2.37% / −0.40%) | 1597.6 / 1555.1 / 1542.4 (−3.46% / −0.81%) | 778.0 / 830.0 / 840.1 (+7.99% / +1.22%) |
| lobehub | 153.65 / 157.49 / 157.47 (+2.48% / −0.01%) | 5726.6 / 5614.6 / 5566.6 (−2.79% / −0.86%) | 3782.9 / 4051.8 / 4045.9 (+6.95% / −0.15%) |
| sentry | 72.95 / 75.34 / 75.07 (+2.91% / −0.35%) | 1910.1 / 1996.6 / 1979.0 (+3.61% / −0.88%) | 1120.5 / 1172.5 / 1160.7 (+3.59% / −1.00%) |

## Smaller signature and value-link records

A signature stores the common argument counts inline. The cached minimum
uses zero for an unresolved count and reserves the last code for the wide
form. Large values use the same 32-bit representations as before in the
rare fields. This reduces a signature from 48 to 40 bytes with compressed
pointers and from 72 to 64 bytes with plain pointers on 64-bit hosts.
The less common tail grows by eight bytes.

A value link usually needs either a target and mapper or two types.
The active pair and its lifetimes are preserved by `PackedPair`. A wide
second handle or a link that needs additional fields uses a typed tail.
The first handle and the tail pointer keep all 32 bits. A fork copies
the tail before writing. The ordinary compressed link now uses 12 bytes.
The plain implementation holds the corresponding Rust enum.

I measured both changes independently against the same parser build
(`9b1323138`) on the [nine-project workload](#nine-project-comparisons).
The signature change moved median instructions by +0.03%, peak RSS by
−0.06% and elapsed time by −0.21%. The value links moved those medians
by +0.05%, −0.90% and +0.30%. Peak RSS fell on seven and eight of nine
projects respectively. The latter change on VS Code reduced instructions
by 0.67%, RSS by 1.19% and elapsed time by 0.62%. The table gives the
parser build, signatures alone and value links alone. The two percentages
compare the last build with each of the first two in turn.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.28 / 73.28 / 72.79 (−0.67% / −0.67%) | 2147.5 / 2137.3 / 2121.8 (−1.19% / −0.72%) | 902.4 / 900.5 / 896.8 (−0.62% / −0.41%) |
| xstate-main | 5.55 / 5.55 / 5.55 (−0.15% / −0.04%) | 224.1 / 224.0 / 222.1 (−0.90% / −0.84%) | 121.6 / 121.3 / 122.3 (+0.54% / +0.79%) |
| webpack | 9.53 / 9.53 / 9.53 (+0.05% / −0.00%) | 427.5 / 427.5 / 423.5 (−0.93% / −0.92%) | 148.5 / 155.8 / 151.9 (+2.27% / −2.52%) |
| Compiler | 1.53 / 1.53 / 1.53 (+0.13% / +0.10%) | 75.2 / 75.2 / 74.9 (−0.33% / −0.29%) | 61.3 / 61.1 / 61.5 (+0.30% / +0.68%) |
| Compiler-Unions | 2.52 / 2.52 / 2.52 (+0.09% / +0.05%) | 79.7 / 79.5 / 79.7 (−0.06% / +0.16%) | 89.9 / 93.1 / 91.5 (+1.75% / −1.77%) |
| supabase-studio | 41.00 / 41.01 / 41.02 (+0.05% / +0.04%) | 1419.6 / 1416.9 / 1404.9 (−1.04% / −0.85%) | 826.0 / 884.6 / 843.6 (+2.12% / −4.64%) |
| mikro-orm | 38.36 / 38.52 / 38.56 (+0.50% / +0.10%) | 1449.6 / 1448.5 / 1408.7 (−2.82% / −2.75%) | 645.8 / 602.3 / 629.1 (−2.58% / +4.45%) |
| drizzle-orm | 1.52 / 1.53 / 1.53 (+0.07% / −0.09%) | 92.1 / 92.3 / 92.2 (+0.12% / −0.12%) | 49.0 / 47.5 / 45.6 (−6.91% / −4.10%) |
| date-fns | 2.91 / 2.90 / 2.91 (−0.01% / +0.25%) | 134.8 / 134.9 / 134.1 (−0.46% / −0.58%) | 120.6 / 121.8 / 116.4 (−3.50% / −4.45%) |

## No-emit watch and build diagnostics

A watch session and a build keep a file graph across programs. Putting the
whole semantic pass there also kept every type produced by that pass.
The built-in pool now uses a local checker graph for semantic passes that
need neither emit nor declarations when the program opts into checker
regions. Incremental checks retain assignment and file order so a deferred
global still belongs to the file that discovered it. Shared-graph forks
still borrow their seed. Other passes still use their assigned checkers.

After global diagnostics the single-threaded integration case records
the program checker's used bytes. Both the ordinary and incremental
no-emit paths finish with zero additional bytes there. Both declaration
controls grow the retained checker graph. All four report TS2322 at
the file after the batch ends and include the work in the type count.
The pinned Go compiler reports the same error in all four configurations.
This check measures the semantic records in that graph alone. The slot
still owns its initialization, and parsed files, symbols and diagnostics
remain in the session graph.

## Reusing the compressed pointer reservation

The allocator keeps the original reservation mapped for its entire
lifetime. Handles recover a pointer relative to its base. Replacing
parts of that allocation with new mappings could leave a slice spanning
two separately created mappings when the free list coalesces chunks.
The new release path asks the kernel to discard pages and prevents
access to them until the next commit.

On Linux, [MADV_DONTNEED for private anonymous pages](https://www.man7.org/linux/man-pages/man2/madvise.2.html)
provides zero-filled pages on access. On Apple platforms the allocator
requests [reusable pages and zeroing on reuse](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/vm/vm_map.c).
If zeroing is unavailable it clears the recycled prefix itself. Fresh
pages beyond the old high-water mark need no work. Tests cover overflow,
a dirty prefix followed by new pages, and a typed slice that crosses
the boundary between two recycled chunks beside a live allocation.

The version 140 prototype against version 131 used the nine-project
method below. Median changes were +0.02% in retired instructions, −0.07%
in peak RSS and +0.76% in elapsed time. This comparison includes the
intervening file allocation and native-reference changes. A separate
experiment that recovered provenance at every dereference increased
instructions by 2.33% and was dropped.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.30 → 72.86 (−0.59%) | 2143.9 → 2142.3 (−0.07%) | 914.4 → 905.0 (−1.03%) |
| xstate-main | 5.55 → 5.55 (−0.06%) | 224.5 → 224.0 (−0.24%) | 119.9 → 121.6 (+1.45%) |
| webpack | 9.64 → 9.65 (+0.07%) | 425.3 → 429.5 (+0.98%) | 150.0 → 149.1 (−0.62%) |
| Compiler | 1.53 → 1.53 (−0.04%) | 75.6 → 75.1 (−0.60%) | 62.3 → 63.3 (+1.55%) |
| Compiler-Unions | 2.51 → 2.52 (+0.06%) | 80.0 → 80.0 (−0.04%) | 95.5 → 93.2 (−2.34%) |
| supabase-studio | 41.12 → 41.15 (+0.07%) | 1427.1 → 1422.6 (−0.31%) | 848.0 → 827.0 (−2.47%) |
| mikro-orm | 38.22 → 38.23 (+0.03%) | 1448.0 → 1452.4 (+0.30%) | 609.6 → 621.2 (+1.90%) |
| drizzle-orm | 1.53 → 1.53 (+0.02%) | 92.5 → 92.1 (−0.37%) | 45.7 → 46.2 (+1.08%) |
| date-fns | 2.91 → 2.90 (−0.30%) | 134.6 → 135.0 (+0.30%) | 116.6 → 117.5 (+0.76%) |

## Borrowed slices, parser initialization and worker lookup

The compiler creates parsed identifiers with their source range and context
flags in place. Token nodes have no children to reparent. The parser still
consumes the pending error flag once. With the pinned compiler baselines,
normal, fast and forced lazy parsing with publication checks completed all
15,854 variants each with the same three, five and three known differences.
All 260 regressions passed under arena poisoning and publication checks.

Packed strings now borrow the same representation as byte slices. Short
byte slices may start at an odd address. The plain-pointer build stores
shared references in ordinary graph handles. The only raw read in its
atomic decoder takes the invariant storage for the exact published value.
The source audit at `783992760` counted 133 sites and eight manual thread
traits. All twelve pointer cases passed strict-provenance Miri. Both
pointer modes produced the expected results for 94 rustc checks each.

The memory report tracks graph chunks until their owners drop. With
`TSRS_MEM_SPLIT=1`, VS Code retained about 954 MiB in the file graph and
403 MiB in checker graphs at the end of checking. The old scratch regions
reported zero bytes of leaf data. The compiler had moved that data into
borrowed graph storage. Releasing a registration cannot invalidate an
outstanding handle, reference or slice.

### Nine-project comparisons

These are independent experiments on the Apple M3 Max, with full debug
symbols and stripping disabled in release. The order rotated across three
binaries. Each project and mode had one warmup per binary, two measured
single-checker runs for retired instructions and three measured default
runs for peak RSS and elapsed time. The output and status agreed on all
189 invocations of each comparison. Percentages summarize the median of
the per-project changes. Short elapsed-time runs can vary substantially.

The packed string change alone against version 126 measured +0.01% in
instructions, −0.02% in RSS and −0.35% in elapsed time. Removing scratch
routing from file allocation measured −0.01%, −0.10% and +0.20%. A
prototype storing worker tables inline made short-lived graphs larger
and showed no consistent elapsed-time benefit.

The parser experiment (version 136 against version 126) measured −0.21%,
+0.15% and −1.46%. Instructions fell on seven projects and peak RSS rose
on eight. The creation hook integration case covers both original source
slices and escaped names.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.24 → 72.66 (+0.58%) | 2147.8 → 2150.9 (+0.15%) | 927.2 → 911.8 (−1.66%) |
| xstate-main | 5.59 → 5.49 (−1.76%) | 224.5 → 224.5 (+0.01%) | 120.6 → 121.4 (+0.66%) |
| webpack | 9.44 → 9.45 (+0.06%) | 423.5 → 426.6 (+0.73%) | 147.9 → 145.7 (−1.46%) |
| Compiler | 1.52 → 1.52 (−0.04%) | 75.4 → 75.5 (+0.04%) | 63.3 → 60.7 (−3.98%) |
| Compiler-Unions | 2.51 → 2.50 (−0.25%) | 79.8 → 79.9 (+0.16%) | 93.1 → 91.4 (−1.76%) |
| supabase-studio | 40.89 → 40.77 (−0.28%) | 1422.1 → 1428.0 (+0.41%) | 837.8 → 852.4 (+1.74%) |
| mikro-orm | 37.86 → 37.86 (−0.00%) | 1446.4 → 1439.3 (−0.49%) | 630.0 → 623.7 (−1.00%) |
| drizzle-orm | 1.51 → 1.51 (−0.21%) | 92.2 → 92.4 (+0.15%) | 46.4 → 46.3 (−0.27%) |
| date-fns | 2.87 → 2.86 (−0.42%) | 133.8 → 134.8 (+0.75%) | 117.3 → 112.7 (−3.90%) |

Version 139 moved the first allocation of a worker into one cold function.
This build includes the file allocation and native reference changes and
predates the parser change. Against version 131, the first build with
graph memory reporting, instructions fell on nine projects, RSS on eight
and time on six. Medians were −0.83%, −0.36% and −1.27%. A separate
comparison against version 126 measured −0.04%, +0.04% and −1.21%.
The comparison below uses version 131 as the baseline.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 73.30 → 72.66 (−0.86%) | 2143.9 → 2147.4 (+0.16%) | 914.4 → 902.0 (−1.35%) |
| xstate-main | 5.55 → 5.50 (−0.97%) | 224.5 → 223.9 (−0.28%) | 119.9 → 118.9 (−0.84%) |
| webpack | 9.64 → 9.45 (−1.96%) | 425.3 → 423.7 (−0.39%) | 150.0 → 148.1 (−1.27%) |
| Compiler | 1.53 → 1.52 (−0.83%) | 75.6 → 75.3 (−0.37%) | 62.3 → 62.4 (+0.17%) |
| Compiler-Unions | 2.51 → 2.51 (−0.35%) | 80.0 → 79.7 (−0.37%) | 95.5 → 90.4 (−5.33%) |
| supabase-studio | 41.12 → 40.84 (−0.68%) | 1427.1 → 1423.5 (−0.26%) | 848.0 → 826.1 (−2.58%) |
| mikro-orm | 38.22 → 37.90 (−0.82%) | 1448.0 → 1439.9 (−0.56%) | 609.6 → 593.8 (−2.59%) |
| drizzle-orm | 1.53 → 1.51 (−1.12%) | 92.5 → 92.2 (−0.32%) | 45.7 → 45.7 (+0.18%) |
| date-fns | 2.91 → 2.89 (−0.58%) | 134.6 → 134.2 (−0.36%) | 116.6 → 117.6 (+0.82%) |

## Thread arenas and the binding audit

Version 125 gives the permanent thread arenas graph-owned roots. The
spare pool and statistics code hold shared references to those roots.
They use the same region lock as writers. The thread-local pointer is
only an identity. The current and scratch allocators are reached through
the entered scopes that own them. The safety inventory now lists 137
sites, down six, and 12 manual Send or Sync implementations, down three.

Version 126 extends `TSRS_CHECK_SHARED=1` to the borrowed graph. Each
file collects its parse allocations and publishes them with the
binder's allocations when binding finishes. A worker can parse one
file and then bind another. Temporary checker records and files still
being built in the same graph stay writable. The registry shares the
range-tracking implementation with the experimental shared checker.
Entries have weak owners and expire before the arena releases its
chunks. The ordinary release build omits the per-file audit state.

A prototype froze every live graph. In the baseline runner this froze
a type cache used by a separate program and nodes another binder still
had to initialize. On the pinned suite the file-scoped audit ran all
15,854 variants with zero failures, crashes and timeouts in all six
categories. Only the three known differences remained. All 260
regressions passed with auditing enabled. An integration case exercises
an interrupted parse, a second file, a chunk boundary and a binder on
another thread. The default, plain-pointer and shared-graph core suites
passed 227, 221 and 231 cases. Strict-provenance Miri passed ten focused
scope and handoff tests and skipped one subprocess case.

The table compares versions 123 and 125 under the [same eight-project
protocol](#command-lifetime-and-destructor-lists). All 168 outputs and
statuses matched. Median instructions changed by +0.01%, RSS by +0.10%
and elapsed time by −0.13%. The change addresses ownership. The third
binary, version 124, tested object payload tags in place of some mutable
flag tests. Its medians against version 123 were +0.07%, +0.11% and
−0.97%. It increased instructions on five projects and required extra
assumptions about how payloads correspond to mutable flags. It was left
out.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.12 → 72.11 (−0.00%) | 2141.1 → 2146.9 (+0.27%) | 889.1 → 900.3 (+1.26%) |
| xstate-main | 5.50 → 5.49 (−0.21%) | 224.4 → 224.1 (−0.13%) | 120.4 → 120.7 (+0.27%) |
| webpack | 9.45 → 9.45 (+0.03%) | 428.7 → 423.7 (−1.17%) | 147.9 → 148.1 (+0.13%) |
| Compiler | 1.52 → 1.52 (+0.04%) | 75.2 → 75.2 (+0.00%) | 63.8 → 63.5 (−0.38%) |
| Compiler-Unions | 2.51 → 2.51 (+0.05%) | 79.9 → 80.0 (+0.14%) | 95.2 → 93.8 (−1.40%) |
| mikro-orm | 37.86 → 38.02 (+0.43%) | 1451.5 → 1461.6 (+0.70%) | 618.9 → 639.7 (+3.36%) |
| drizzle-orm | 1.51 → 1.51 (−0.06%) | 92.1 → 92.2 (+0.08%) | 45.9 → 45.4 (−0.97%) |
| date-fns | 2.87 → 2.87 (−0.01%) | 134.1 → 134.2 (+0.12%) | 115.5 → 114.6 (−0.79%) |

## Checker-local mapper reuse

Version 123 gives each checker its own temporary mapper and inference
pools. A fork starts with empty pools. The graph no longer reserves
64 cache-line-padded bins or locks a bin selected by thread ID for
each operation. An inference snapshot is consumed when recycled. A
retained mapper marks its context as escaped before recycling can
claim the records.

The [command lifetime comparison](#command-lifetime-and-destructor-lists)
also measured this change against version 122. All three medians fell,
by 0.27% for instructions, 0.07% for RSS and 0.51% for elapsed time.
The largest change was on mikro-orm, with 2.91% fewer instructions
and 1.10% higher peak RSS. Five projects improved on each measure.
The 38 checker and 97 compiler integration cases passed, including
the test that keeps a retained mapper alive through 1,024 reuses.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.36 → 72.59 (+0.32%) | 2147.2 → 2146.3 (−0.04%) | 919.8 → 900.3 (−2.13%) |
| xstate-main | 5.53 → 5.49 (−0.77%) | 223.9 → 223.7 (−0.10%) | 121.1 → 120.2 (−0.77%) |
| webpack | 9.47 → 9.45 (−0.29%) | 424.6 → 422.6 (−0.48%) | 150.3 → 151.3 (+0.67%) |
| Compiler | 1.52 → 1.52 (−0.31%) | 75.0 → 75.0 (+0.06%) | 63.9 → 62.5 (−2.31%) |
| Compiler-Unions | 2.51 → 2.50 (−0.26%) | 80.1 → 79.8 (−0.49%) | 92.8 → 97.4 (+4.91%) |
| mikro-orm | 39.00 → 37.86 (−2.91%) | 1430.6 → 1446.3 (+1.10%) | 639.6 → 616.9 (−3.55%) |
| drizzle-orm | 1.51 → 1.51 (+0.07%) | 92.1 → 92.0 (−0.14%) | 45.9 → 45.8 (−0.25%) |
| date-fns | 2.87 → 2.87 (+0.00%) | 133.3 → 133.9 (+0.42%) | 113.9 → 114.9 (+0.92%) |

## Command lifetime and destructor lists

Version 122 uses a static owner for the command-line invocation. Rust
[does not drop static items at process exit](https://doc.rust-lang.org/reference/items/static-items.html).
The owner can therefore skip the per-worker lists of record and slice
destructors. The entry point still borrows the graph for the callback.
The opt-in requires a static borrow of a private graph. A graph with a
shared buffer cannot opt in. The language server, standalone API, and
temporary diagnostic batches keep their normal destruction paths.

The core integration case checks the capacity of both lists and the last
strong reference to a marker in an ordinary graph. It passed under
strict-provenance Miri. All 226 default, 220 plain-pointer and 230
shared-graph core tests passed. All 168 CLI cases passed with a Git
identity. Two cache cases failed on the unversioned archive as in the
[earlier comparison](#earlier-comparisons).

I compared versions 121 and 122 on eight catalog projects in the same
release configuration as the full catalog. This run also included the
checker-local mapper experiment. One warmup per mode preceded two
single-checker instruction counts and three default-checker RSS and
elapsed measurements per binary. All 168 interleaved invocations matched
on exit status and output within each project and mode. Instructions
and RSS fell on all eight, with medians of −0.36% and −2.04%. Elapsed
time fell on six, with a median change of −2.09%. Both Compiler projects
took longer in this short run.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.57 → 72.36 (−0.28%) | 2173.6 → 2147.2 (−1.22%) | 981.2 → 919.8 (−6.26%) |
| xstate-main | 5.56 → 5.53 (−0.39%) | 228.1 → 223.9 (−1.82%) | 124.7 → 121.1 (−2.89%) |
| webpack | 9.51 → 9.47 (−0.41%) | 436.0 → 424.6 (−2.62%) | 167.4 → 150.3 (−10.22%) |
| Compiler | 1.53 → 1.52 (−0.33%) | 76.1 → 75.0 (−1.46%) | 61.4 → 63.9 (+4.04%) |
| Compiler-Unions | 2.52 → 2.51 (−0.30%) | 80.5 → 80.1 (−0.50%) | 90.6 → 92.8 (+2.40%) |
| mikro-orm | 39.07 → 39.00 (−0.19%) | 1465.1 → 1430.6 (−2.35%) | 647.4 → 639.6 (−1.20%) |
| drizzle-orm | 1.52 → 1.51 (−0.64%) | 95.1 → 92.1 (−3.15%) | 46.5 → 45.9 (−1.30%) |
| date-fns | 2.88 → 2.87 (−0.49%) | 136.4 → 133.3 (−2.26%) | 118.6 → 113.9 (−3.99%) |

## One allocation path

Version 121 makes all chunks grow upward. Both a hot allocation and
the first allocation in a new chunk use the same alignment and bounds
checks. Comparing the end against the original cursor also detects
overflow during alignment. Memory accounting now treats the suffix as
unused, and Linux can discard only full pages within that suffix.
The audit counts 143 sites, two fewer than before.

In the [eight-project comparison](#ordinary-catalog-checks) the allocator
reduced instructions on all eight relative to the scoped checker, with
a median change of −0.42%. Median RSS changed by −0.06% and elapsed time
by +0.13%. The core suites passed 225 cases by default, 219 with plain
pointers and 229 with the shared graph. Strict-provenance Miri passed the
mixed-alignment case across chunk boundaries. The Linux build cross-checked
the page-discard path. The performance runs were on macOS.

## Scoped checker records

The program owns files, symbols and diagnostics for `'db`. Version 120
gives types, signatures, mappers, inference contexts and their lists a
second lifetime, `'cx`. The program can outlive a checker. In the pool,
the diagnostic callback accepts a checker with
[any valid borrow](https://doc.rust-lang.org/reference/trait-bounds.html#higher-ranked-trait-bounds).
It can return file diagnostics but cannot place a temporary type in a
longer-lived cache. Emit and other callers that retain handles continue
to use the program lifetime.

In eligible parallel `--fast --noEmit --maxMemory` checks, each worker
creates a checker with its own typed storage. Between files, the pool can
retire a large checker based on its reserved chunks and link tables.
The worker collects diagnostics and counters before dropping each batch,
including its last batch. The original checker stays available for global
diagnostics. Its initialization counts once. The experimental shared
graph retains its seed and continues to use the existing fork path.

The [integration case](../crates/tsrs_compiler/tests/integration/checker_test.rs)
checks where a type and property slice live. A weak reference to a marker
expires after each of two batches while both reports still refer to the
source file. The pinned Go compiler reports TS2322 at line 11, column 7.
Three positive and five negative rustc checks cover returning diagnostics,
checking a local type, retaining a temporary type, moving the storage
and returning the checker.

### Memory target measurements

I used `--fast --noEmit --checkers 4 --maxMemory 512M` with the default
128 MiB retirement threshold, one warmup with extended diagnostics and
four timed runs per binary in alternating order. The same unstripped
release settings and counter collection as the version 115 comparison
apply here. These instruction counts include all four workers. The table
compares version 115 with the scoped checker. Timed output and exit status
matched on all four projects.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms | Warmup retirements |
| --- | ---: | ---: | ---: | ---: |
| vscode | 77.09 → 77.32 | 1949.15 → 1901.59 | 1939.77 → 1901.38 | 0 → 4 |
| t3code-server | 47.18 → 46.46 | 1053.74 → 1026.27 | 1218.92 → 1124.14 | 0 → 0 |
| mikro-orm | 45.95 → 45.77 | 1050.10 → 1052.66 | 1126.96 → 1093.84 | no counter |
| webpack | 10.77 → 10.76 | 339.14 → 339.54 | 247.08 → 243.73 | 0 → 0 |

The target is advisory. Files, binder data and retained diagnostics can
already exceed it. A worker finishing early can release its final batch
without a retirement. Scheduling also affects peak RSS and timing. The
warmup showed a retirement only on vscode. A separate comparison below
uses the ordinary catalog flags.

### Ordinary catalog checks

With the same release profile, I compared version 115, the scoped checker
and a separate allocator experiment. These eight projects used one warmup,
two single-checker and three default runs per build, interleaved as in the
full catalog below. All 168 statuses and outputs agreed for each project
and mode. Against version 115 the scoped checker alone moved the medians
by less than 0.01% in instructions, +0.13% in peak RSS and −0.20% in
elapsed time. The third build used one checked upward allocation path
for thread and region chunks. Its two percentages compare it with the
first and second builds in that order.

The compiler suites at the pinned revision matched the version 115
results in all three modes and all 260 regression cases passed. The Go
editor suite, Node API suite and linter baselines also matched. A watcher
stress case lost two macOS events during concurrent release builds. All
57 watcher tests passed on a serial rerun. The shared-graph test count
is now 423. Strict Clippy passed in both configurations. Linux and
WebAssembly cross-checks passed.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Version 115 | -0.36% | 8/8 | +0.01% | 3/8 | -0.59% | 5/8 |
| Scoped checker | -0.42% | 8/8 | -0.06% | 4/8 | +0.13% | 3/8 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 72.98 / 72.99 / 72.66 (-0.44% / -0.45%) | 2175.8 / 2179.1 / 2174.7 (-0.05% / -0.20%) | 1040.6 / 1041.1 / 1042.9 (+0.22% / +0.17%) |
| xstate-main | 5.60 / 5.59 / 5.55 (-0.79% / -0.75%) | 228.7 / 228.3 / 228.6 (-0.04% / +0.16%) | 125.2 / 124.7 / 123.1 (-1.68% / -1.23%) |
| webpack | 9.66 / 9.55 / 9.52 (-1.53% / -0.40%) | 426.9 / 432.0 / 430.7 (+0.90% / -0.30%) | 158.7 / 153.9 / 157.1 (-0.99% / +2.08%) |
| Compiler | 1.53 / 1.53 / 1.53 (-0.32% / -0.44%) | 76.1 / 76.2 / 76.1 (+0.00% / -0.12%) | 62.4 / 64.3 / 62.3 (-0.19% / -3.08%) |
| Compiler-Unions | 2.52 / 2.52 / 2.51 (-0.28% / -0.28%) | 80.7 / 80.2 / 80.7 (+0.02% / +0.64%) | 91.6 / 91.7 / 94.5 (+3.20% / +3.06%) |
| mikro-orm | 39.21 / 39.20 / 39.08 (-0.34% / -0.31%) | 1456.4 / 1462.9 / 1440.7 (-1.08% / -1.52%) | 676.4 / 660.5 / 666.8 (-1.43% / +0.96%) |
| drizzle-orm | 1.53 / 1.53 / 1.52 (-0.38% / -0.38%) | 94.6 / 94.8 / 94.8 (+0.13% / +0.00%) | 47.3 / 47.6 / 47.7 (+0.80% / +0.09%) |
| date-fns | 2.89 / 2.90 / 2.89 (-0.16% / -0.66%) | 137.3 / 137.0 / 137.5 (+0.08% / +0.33%) | 118.3 / 117.6 / 116.3 (-1.74% / -1.11%) |

## Borrowed compiler graphs

Version 115 carries the graph lifetime through the compiler, tooling and
server APIs. Every copy of `P<'db, T>` borrows its owner. A caller needs
a graph or a borrowed allocator to create one. The parser, AST, binder,
checker, compiler and server crates forbid unsafe code. The source audit
counts 145 unsafe sites and lifetime escapes and 15 manual thread-safety
implementations, down from 466 and 29 at `9cb24ea7c20d`. Low-level storage,
pointer compression and platform boundaries still contain unsafe code.

The owner types describe what can run destructors. A file graph owns syntax,
symbols and diagnostics. Configuration and program storage add their own
record types. Each worker writes to local chunks and a scoped thread can
hand its results to another reader of the graph. Dropless allocations have
a compile-time check. A typed writer ties the drop requirements of records
with destructors to the owner. The shared-graph build uses typed writers
for fields that own overlay changes.

The AST generator produces both the allocation path and the payload
projection from one schema. Checker types also store their payload inline,
using dense discriminants. In the standalone API, independent snapshot
histories have independent owners. An update keeps its base graph, and a
request pins the graph until it exits. Shared parse identities contain
IDs, so a wire reference need not keep an old compiler graph alive.

In the [full catalog comparison](#version-115-catalog-results), median
instruction count rose 4.00%, peak RSS rose 1.68% and elapsed time rose
9.84% against the original compiler. Peak RSS on vscode rose 15.54%. The
program graph still owns the syntax and binding records of checked leaves.
Retiring their old scratch regions does not release those records. In
version 115 retiring a checker released its link tables and caches while
the program kept its semantic records.

### Verification of the graph migration

With the pinned reference at `715a8bf8d11b6ffac48be74167ea8caefa09e7a7`,
the three compiler runs covered 15,854 variants each. Normal, fast and
forced lazy declaration parsing had 3, 5 and 3 known differences and no
unexpected differences. All 260 regression cases passed. The Go fourslash
suite passed 4,243 with 408 skipped. The Node API suite passed 1,178
with four skipped, two TODOs and three soft mismatches. The lint baseline
runner passed 8,829 cases with 26 upstream skips.

Strict Clippy passed with default and all features. All nine generators
reproduced the checked-in output. The shared-graph builds of core, AST,
checker and compiler passed 422 integration tests. Strict-provenance Miri
passed all eight record tests with plain pointers. In a separate rustc
check, all 94 positive and negative examples behaved as expected in each
pointer mode, including owner drops, borrowed buffers, cross-thread reads
and writes through shared cells.

### Version 115 catalog results

The catalog runs used the same Apple M3 Max, Rust build settings, release
symbols and unstripped binaries. I checked the project commits, warmed up
once per compiler and mode, then interleaved three runs with one checker
and six with the default checker count. The three compilers rotated through
all six orders in the parallel runs. I measured retired instructions with
one checker and peak RSS and elapsed time with the default count using
`/usr/bin/time -l`. The tables use per-project medians and the median of
the 22 relative changes. Each set of 726 invocations matched on status,
full output and diagnostics for each project and checker count.

Each cell gives the original compiler (`9cb24ea7c20d`), the symlink
cache change (`691077fcd`), and the graph migration (`c6cecef00`) in
order. Percentages compare the last build with each earlier build.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +4.00% | 3/22 | +1.68% | 9/22 | +9.84% | 1/22 |
| Version 91 | +2.87% | 0/22 | +2.30% | 0/22 | +4.94% | 0/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.22 / 70.68 / 72.94 (+3.88% / +3.20%) | 1880.8 / 1840.7 / 2173.0 (+15.54% / +18.05%) | 928.3 / 952.1 / 1024.6 (+10.37% / +7.62%) |
| xstate-main | 5.38 / 5.42 / 5.60 (+4.13% / +3.21%) | 223.8 / 215.3 / 228.1 (+1.91% / +5.94%) | 116.1 / 121.0 / 127.9 (+10.13% / +5.66%) |
| webpack | 9.15 / 9.26 / 9.55 (+4.34% / +3.10%) | 442.2 / 426.5 / 430.4 (-2.66% / +0.93%) | 142.8 / 146.4 / 152.7 (+6.87% / +4.24%) |
| mui-docs | 33.28 / 34.08 / 35.19 (+5.72% / +3.24%) | 1417.6 / 1394.8 / 1416.3 (-0.09% / +1.54%) | 1022.2 / 1068.4 / 1086.8 (+6.32% / +1.73%) |
| Compiler | 1.49 / 1.50 / 1.54 (+2.75% / +2.71%) | 73.7 / 75.0 / 76.0 (+3.14% / +1.29%) | 62.3 / 61.9 / 64.1 (+2.86% / +3.44%) |
| Compiler-Unions | 2.53 / 2.48 / 2.52 (-0.39% / +1.76%) | 78.8 / 79.6 / 80.6 (+2.36% / +1.28%) | 89.5 / 92.3 / 95.2 (+6.28% / +3.11%) |
| cal-diy | 27.25 / 27.50 / 28.36 (+4.08% / +3.12%) | 1549.6 / 1523.5 / 1538.7 (-0.70% / +1.00%) | 635.2 / 658.7 / 695.8 (+9.54% / +5.63%) |
| formbricks-web | 35.94 / 36.44 / 37.46 (+4.23% / +2.80%) | 1707.5 / 1679.5 / 1768.0 (+3.54% / +5.27%) | 700.2 / 748.7 / 789.4 (+12.74% / +5.43%) |
| supabase-studio | 39.92 / 40.39 / 41.38 (+3.66% / +2.46%) | 1421.6 / 1393.4 / 1442.7 (+1.48% / +3.54%) | 754.5 / 843.4 / 865.7 (+14.74% / +2.65%) |
| t3code-server | 30.21 / 30.91 / 31.87 (+5.48% / +3.09%) | 1412.5 / 1388.9 / 1478.1 (+4.64% / +6.42%) | 611.6 / 659.6 / 703.6 (+15.03% / +6.66%) |
| mikro-orm | 36.83 / 37.34 / 39.22 (+6.50% / +5.05%) | 1447.8 / 1424.9 / 1441.6 (-0.43% / +1.17%) | 563.2 / 612.6 / 655.3 (+16.35% / +6.98%) |
| next-packages-next | 15.17 / 15.24 / 15.77 (+3.93% / +3.44%) | 580.9 / 559.5 / 569.8 (-1.90% / +1.84%) | 230.7 / 243.3 / 254.9 (+10.51% / +4.80%) |
| next-root | 16.79 / 16.85 / 17.25 (+2.76% / +2.38%) | 436.2 / 417.6 / 467.1 (+7.10% / +11.88%) | 392.2 / 393.5 / 407.9 (+3.99% / +3.66%) |
| storybook | 8.61 / 8.83 / 9.01 (+4.63% / +2.03%) | 424.8 / 414.4 / 417.8 (-1.65% / +0.82%) | 168.4 / 173.2 / 180.9 (+7.46% / +4.45%) |
| nuxt | 8.79 / 8.81 / 9.02 (+2.56% / +2.34%) | 423.6 / 407.7 / 420.5 (-0.72% / +3.14%) | 186.6 / 195.3 / 203.4 (+9.00% / +4.11%) |
| playwright | 6.51 / 6.55 / 6.75 (+3.71% / +3.01%) | 399.5 / 393.9 / 399.0 (-0.14% / +1.29%) | 120.4 / 127.3 / 137.5 (+14.18% / +7.97%) |
| drizzle-orm | 1.54 / 1.51 / 1.53 (-0.39% / +1.24%) | 93.1 / 91.6 / 94.9 (+1.88% / +3.59%) | 45.6 / 45.6 / 48.0 (+5.37% / +5.19%) |
| typeorm | 6.86 / 6.86 / 7.04 (+2.62% / +2.62%) | 226.5 / 226.3 / 231.5 (+2.21% / +2.28%) | 169.3 / 174.2 / 176.5 (+4.27% / +1.35%) |
| date-fns | 3.13 / 2.89 / 2.90 (-7.50% / +0.40%) | 133.4 / 133.7 / 136.8 (+2.59% / +2.33%) | 133.0 / 116.8 / 118.2 (-11.12% / +1.19%) |
| opencode-core | 21.79 / 22.12 / 22.71 (+4.24% / +2.69%) | 1613.4 / 1565.3 / 1611.4 (-0.12% / +2.94%) | 831.1 / 858.6 / 915.7 (+10.18% / +6.65%) |
| lobehub | 153.68 / 156.71 / 161.32 (+4.97% / +2.94%) | 5720.7 / 5680.3 / 5756.5 (+0.63% / +1.34%) | 3823.1 / 4061.2 / 4267.9 (+11.63% / +5.09%) |
| sentry | 72.94 / 73.88 / 76.20 (+4.47% / +3.14%) | 1911.2 / 1883.7 / 2051.5 (+7.34% / +8.91%) | 1126.6 / 1182.7 / 1254.2 (+11.33% / +6.05%) |

## Earlier comparisons

In the [version 89 comparison](#version-89-catalog-results) against
the original compiler, median peak RSS fell 1.73%. Retired
instructions rose 0.78% and elapsed time rose 4.91%.
The main graph migration and no-regression goal remain open.

In the [version 84 comparison](#version-84-catalog-results), median peak
RSS fell 1.57% against the original compiler. Instructions rose 0.85%
and elapsed time rose 4.38%. The typed storage through version 87
supports parallel allocation. Migration of the main graph and the
no-regression target are still open.

In the [version 81 comparison](#version-81-catalog-results), peak
RSS fell 1.65% at the median against the original compiler. Retired
instructions rose 1.05% and elapsed time rose 3.78%. The new borrowed
allocation interfaces and temporary declaration graphs still leave the
main compiler graph and the no-regression requirement open.

In the [version 79 comparison](#version-79-catalog-results), the
ownership changes had little effect on the compiler medians relative
to `2896026de`. Instructions fell 0.003%, peak RSS rose 0.05% and
elapsed time rose 0.19%. Against the original compiler, median peak
RSS fell 1.59%, instructions rose 0.69% and elapsed time rose 4.40%.
The checked AST experiment stays separate because it increased
instructions on all 22 projects. The [protocol workload](#protocol-name-retention)
with unique client extensions used 96.1% less peak RSS. The graph
lifetime and no-regression goals are still open.

In the [version 78 comparison](#version-78-catalog-results) with
the previous commit, `52ebee34f`, median retired instructions fell
0.23%, peak RSS fell 0.16% and elapsed time fell 0.45%. Against
`9cb24ea7c20d`, peak RSS fell 1.77% while instructions rose 0.82%
and elapsed time rose 4.66%. The no-regression requirement remains open.

In the [version 77 comparison](#version-77-catalog-results) with
`9cb24ea7c20d`, median peak RSS fell 1.45% and was lower on 16
of 22 projects. Retired instructions rose 1.08% and elapsed time
rose 4.62%. Against version 75, `71c1e79ac`, instructions
fell 0.35%, peak RSS rose 0.29% and elapsed time rose 0.54%.
The no-regression requirement remains unmet.

In the [version 75 comparison](#version-75-catalog-results) against
`9cb24ea7c20d`, median peak RSS fell 1.67%. Peak RSS was lower on 20
of 22 projects. Retired instructions rose 1.45% and elapsed time rose
4.57% at the median. Only two projects were faster. All six
[longer repeats](#repeating-the-largest-increases-in-version-75)
confirmed increased elapsed time. The no-regression requirement remains
unmet.

The [version 73 comparison](#version-73-catalog-results) predates the new
field projections, typed reuse cache and single-allocation types.
Peak RSS fell on 22 of 22 projects. Instructions fell on 4, and
elapsed time fell on 1. The median changes were −1.51%, +1.54%
and +5.79% respectively. The no-regression requirement remains unmet.

The [version 67 comparison](#version-67-catalog-results) predates the typed
checker payloads, borrowed AST projections and reuse changes. Peak RSS fell
on all 22 projects. Instructions fell on eight and elapsed time fell on
two. The median changes were −1.66%, +0.29% and +4.41% respectively.

The [version 60 comparison](#version-60-catalog-results) predates the typed links and slab changes.
Peak RSS fell on 21 of 22 projects. Instructions fell on 5, and
elapsed time fell on 3. The median changes were −1.70%, +0.69%
and +2.27% respectively. The no-regression requirement remains unmet.

The [version 54 comparison](#version-54-catalog-results) predates the
lookup and mapper changes.
Peak RSS fell on all 22 projects, with a median reduction of 1.70%. Retired
instructions rose 0.78% and elapsed time rose 4.18% at the median. The
[longer runs](#repeating-the-four-largest-slowdowns-in-version-54)
confirmed all four of the largest slowdowns. The no-regression requirement
remains unmet.

The [version 50 comparison](#version-50-catalog-results) predates the
[destructor fixes](#destructors-after-mutation-and-recycling).
Peak RSS fell on 21 of 22 projects. Instructions fell on 4, and
elapsed time fell on 2. The median changes were −1.85%, +0.76%
and +3.24% respectively. The no-regression requirement remains unmet.

The [version 26 comparison](#typed-overlay-and-recursion-comparison)
found fewer retired instructions on all 22 projects and lower peak RSS on
20. The median changes were −1.10% and −1.71%. Wall time fell on 12 with
an ordinary median of −0.17% and an order-balanced median of +0.37%.
The [longer runs](#forty-pair-comparison-of-version-26) still show small
increases in memory on Compiler and elapsed time on several projects.
The no-regression goal remains open.

The [earlier full comparison](#deferring-file-assignment-after-option-errors)
of version 9 found lower peak RSS and fewer retired instructions on all 22
projects. The median changes were −2.41% and −1.93% respectively. Elapsed time
fell on 14 projects and rose on eight. The catalog median fell 0.19%.

The broader migration removed 326 sites but increased memory and instruction
counts on all 22 projects. Its source patch is retained for comparison.
The [safety analysis](#what-still-prevents-safe-region-reclamation) explains
why neither approach establishes safe region reclamation. A separate
[ownership prototype](#an-isolated-ownership-prototype) demonstrates an
owner-bound syntax traversal and the compile-time failure of an escaping view.

The table reports the median percentage change from `9cb24ea7c20d` across all
22 catalog projects. Lower is better. Each version uses its own paired baseline.
Selective repeats are reported separately. Instructions use one checker. Peak
resident memory and elapsed time use the default count.

| Version | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| Initial broader migration | +21.15% | +19.60% | +18.33% |
| Optimized broader migration | +17.16% | +13.05% | +17.44% |
| Ownership first | −0.35% | −0.17% | +1.89% |
| Typed header | −1.16% | −0.68% | +0.65% |
| Typed links | −1.70% | −0.61% | −0.41% |
| Shared workers | −1.82% | −2.01% | +0.30% |
| Cached symbols | −2.04% | −2.08% | −0.28% |
| Borrowed paths | −1.98% | −2.31% | −0.56% |
| File lookup | −2.05% | −2.26% | −0.35% |
| Deferred assignment | −1.93% | −2.41% | −0.19% |
| Checker pages and typed symbol tables (17) | −0.58% | −1.41% | +1.75% |
| Active mapper cache (23) | −1.43% | −1.58% | +0.85% |
| Compact mapper cache (25) | −1.13% | −1.74% | +0.66% |
| Typed overlays and recursion (26) | −1.10% | −1.71% | −0.17% |
| Synchronized fields and checker-owned walks (50) | +0.76% | −1.85% | +3.24% |
| Arena destructor fixes (54) | +0.78% | −1.70% | +4.18% |
| Scoped mappers and typed comparisons (60) | +0.69% | −1.70% | +2.27% |
| Typed links and shared slabs (67) | +0.29% | −1.66% | +4.41% |
| Borrowed AST and typed checker records (73) | +1.54% | −1.51% | +5.79% |
| Typed AST fields and co-allocated types (74) | +2.64% | −1.72% | +5.14% |
| Checked field projections and typed reuse (75) | +1.45% | −1.67% | +4.57% |
| Isolated parser probes and borrowed file leases (76) | +2.75% | −0.53% | +4.55% |
| Whole scratch slabs and early rejection (77) | +1.08% | −1.45% | +4.62% |
| Owned file metadata and program-scoped handles (78) | +0.82% | −1.77% | +4.66% |
| Owned command hosts and protocol extensions (79) | +0.69% | −1.59% | +4.40% |
| Per-program results and loader-owned text (80) | +0.88% | −1.67% | +4.06% |
| Borrowed scans and owned checker transfers (81) | +1.05% | −1.65% | +3.78% |
| Typed declaration caches (84) | +0.85% | −1.57% | +4.38% |
| Owned regex and package caches (89) | +0.78% | −1.73% | +4.91% |

## Shared compiler storage

### Owners and lifetimes

- A thread-local stack pins allocation targets. Nested region, scratch and
  diagnostic scopes can be dropped out of order. Forgetting a guard pins its
  target until thread teardown. The parser rolls back scanner and parse
  state without reclaiming storage behind copied handles. Lazy declaration
  probes use separate scratch regions. The public checkpoint and rewind
  operations have been removed.
- A program holds the worker pool. A checker lease borrows the pool. Moving a
  pooled checker now relies on its fields implementing `Send`, and the type
  cannot be shared by reference. Destructor registration requires `Send`.
  Per-worker emit state uses `Rc` with weak callbacks. An immutable seed owns
  its region and index together. Forks share immutable maps through `Arc`
  and keep mutable records in their own stores.
- Identifiers refer to a file-local source descriptor. Their text accessors
  borrow the node. A lazy list publishes once. Synthetic type references
  carry the checker ID and slot that own the type. The API codec returns
  `NodeView<'_>` through its checked table lookup. Its record and source
  accessors cannot expose raw handles to a view consumer.
- A single declaration ties semantic payloads to their tags. A sealed trait
  prevents another type claiming an existing tag. Projections return borrows
  of the header. Inference parameters, deferred reference nodes, tuple and
  conditional operands are initialized before publication. Source and target
  recursion paths share a checked borrow with their pending keys. A nested
  call starts only after the outer guard has been dropped.

### Checker-local walks

Each checker owns five relation tables and a separate relater pool for
each relation kind. A lookup borrows the checker. Insertion and cache
clearing take an exclusive borrow. A fork starts with empty tables and
pools. The relater's immutable kind selects the table. Separating pools
can retain more idle relaters when the checker uses several kinds.

A flow walk owns a box. The box returns to the checker after the last
borrow and the checker drops its idle states. An inference walk borrows
the caller's inference list. Only the cleared stacks and visited map are
retained across calls. Neither state needs a copyable arena handle. Nested
walks take separate scratch storage. The flags and memo keys on these
walks use ordinary cells.

The deferred type reference node and the inference parameter are fixed
at construction. A mapper can test distribution from the type header.
Lazy flag writes go through the owning type, which supplies its own ID
without a pointer conversion. Independent 32-bit metadata flags use
relaxed atomics. The owner publishes records separately. The compiler
crate now forbids unsafe code at its root.

### Publication and provenance

Miri found a lost pointer in the early synchronized build. A generic atomic
load treated the bits in a thin slice as an integer. The failure occurred on
the first read of the outer type parameter list after a fork. The corrected
storage uses [typed pointer atomics](https://doc.rust-lang.org/std/sync/atomic/struct.AtomicPtr.html)
for plain handles and tagged pointers. The atomic representation is private
and invariant in the handle type. Compressed handles are nonzero integers.
The scalar path is restricted by convention to initialized pointer-free
values and asserts a lock-free layout. Wide records use checked borrows.
A symbol's tag and key are published together.

The optional shared graph no longer sets read-only page permissions or
installs a signal handler. [Rust only guarantees certain relaxed atomic loads
on read-only pages](https://doc.rust-lang.org/std/sync/atomic/index.html#atomic-accesses-to-read-only-memory).
Acquiring loads and borrow counts require writable storage. Table and cell
writers reject direct writes to a frozen seed. An overlay write stays local
to its checker. The experimental `TSRS_SHARED_GRAPH_PROTECT` switch has
therefore been retired.

A copied packed string or thin slice created from static data can outlive
the region active at construction. The 64-bit overflow form now retains a
two-word descriptor for the process lifetime. This costs 16 bytes before
allocator overhead per overflow construction, even for repeated packing
of the same long input. A borrowed or owner-indexed descriptor is needed to
reclaim it. The ordinary packed form still has no extra allocation.

### Performance experiments after version 26

The safety constraint changed. Shared records now require thread-safe
referents even without diagnostic checks. This justified retesting the
inline symbol filter and typed records under synchronized access. The
broader layout with an unsafe-free AST increased instructions by 15.55%
on its screen. The narrower borrowed-record build used 0.58% more instructions
and 1.54% less peak RSS. Requiring synchronized fields first increased the
instruction median to 7.93% above the original. Type-specific atomic storage,
fewer mutable fields and aligned records cut this to 3.43% on the same ten
projects. These early screens overlapped other work. Their elapsed times are
unsuitable for comparing speed.

The next two screens reached +3.00% instructions after changes to
recursion, mappers and inference records and +2.61% with separate flag
storage. These are medians of ten projects with just two measured pairs
under load. Moving relation caches into the checker and shortening parser
lookahead brought the median to +2.31%. Checker-local inference and flow
walks brought it to +1.68%. Variation was large enough that individual
small workloads changed rank.

The next comparison ran version 49 directly against version 48, with a
warmup and four alternating pairs per project. It measured only
single-checker instructions. The last CLI cases were still running for
part of this screen. Nine projects used fewer instructions. The median
fell 0.64%. The exception was nuxt at +2.59%. The full comparison below
uses fresh pairs against the original compiler.

The parser now uses the top-level list's successful declaration lookahead
for exports. An unambiguous binding after `const` avoids a speculative scan.
The latter shortcut excludes the possible start of `enum`, comments,
escapes and non-ASCII trivia. The checker also reuses a precomputed member
hash and avoids a counting table for two-list intersections with at most
one possible common property. These changes preserve the original order
of property-list resolution.

### Binder and diagnostic snapshots

The first declaration of a name uses one checked table write. It hashes
the name once and allocates a declaration slot only on a miss. The new
symbol has exactly the requested name. It can enter the table directly.
A hit returns the existing symbol and releases the guard before conflict
checking. The earlier [lookup and insertion experiment](perf-lookup-insert.md)
changed general insertion and added out-of-line calls. This version
specializes the binder path because a duplicate search now also acquires
a second atomic borrow.

A relater stores each related diagnostic and its predecessor in a vector.
A snapshot holds an optional one-based index. Restoring the index preserves
other branches. Only the selected branch is copied into reporting order.
An abandoned branch can retain diagnostics until the comparison ends and
the pool keeps the vector capacity. With no diagnostics, saving an error
state takes no vector borrow.

The normalizer returns the regular literal directly. An ordinary reference
with a cached negative single-base result can also return immediately.
This uses the current checker's lazy flags. A deferred node still takes
the argument resolution path.

### Fixing fork isolation and unnecessary destructors

Version 49 kept lazy member slots in a heap vector. The overlay checks each
slot's address against the seed arena. A vector header in the arena does
not put its elements there. After one member of a generic interface was
resolved in the seed, two forks resolved a second member to the **same**
fork-local symbol. The [isolated regression](../crates/tsrs_compiler/tests/integration/sharedgraph_test.rs)
failed on version 49. Version 50 stores the slots in an arena slice and
lends them for the lifetime of the state borrow. Both pointer modes now
share the resolved seed member and retain independent new members.

I stopped the version 49 catalog run after eight complete projects when
the isolation problem surfaced. VS Code used 2.31% more peak RSS and 2.38%
more instructions than the original. In Crossbeam Utils 0.8.23,
`AtomicCell<T>` implements `Drop` even when its payload is `Copy`.
The empty destructor still caused the arena to register the enclosing
node for destruction and to invalidate parser checkpoints. Each single
registration costs 16 bytes on this machine, excluding spare capacity.

The scalar representation now suppresses that empty destructor with
`ManuallyDrop`. `SharedValue` requires `Copy`. The change leaves the
atomic operations intact and makes no change to the handling of records
that own resources. Compile-time assertions check that `Node` and
`NodeList` need no destruction. With `TSRS_ARENA_POISON=1`, 87 compiler
and 14 parser cases passed, including the cases that exercise discarded
speculative allocations.

### Verification of version 50

The dev compiler and test runner used a separate verified checkout of
TypeScript 7.1.2 at `715a8bf8d11b6ffac48be74167ea8caefa09e7a7`.
The workspace's other reference checkout was at a different commit.
All six baseline modes ran on 15,854 variants with no new differences.
The same three known UTF-8 differences remain on one fixture.
The 172-case recursion check also passed with `TSRS_DEEP_NESTED=shadow`.
The pinned Go fourslash harness passed 4,243 cases and skipped 408.

The default integration suites passed 919 cases with seven ignored.
The CLI passed 168 and the regression harness passed 260 runs across
normal and fast modes. On version 48 one macOS build-watch run reported
a stale diagnostic after a symlink edit. Three isolated repeats passed
without changing the test or its timeout. The final suite ran with
two test threads.

The core, AST, checker and compiler suites passed 354 cases with plain
pointers and 364 with the shared graph, with one ignored in each run.
The overlay check passed with both features enabled. Formatting, strict
all-target Clippy, the source audit, the all-feature build check and
`wasm32-wasip1` check passed.

The valid ownership example compiled. Seven groups of invalid examples
failed to compile. They cover escaping views and handles, crossing threads,
reusing a checkpoint, forging a payload tag and calling rewind without
an unsafe block. Twelve checker and six core cases passed Miri with plain
pointers and leak detection disabled. Miri warned about the two exposed
provenance conversions for adjacent payloads and free-list writes. This
run does not exercise pointer compression or check every lifetime.

### Version 50 catalog results

The [method](#method) uses matched release builds on an Apple M3 Max.
The comparison against `9cb24ea7c20d` ran after all test and build jobs
finished. For each project and checker count it warmed up both binaries,
then alternated their order. Four measured pairs used one checker for
retired instructions. Ten measured pairs used the default checker count
for peak RSS and elapsed time. Each percentage compares the medians of
the two binaries. The catalog summary is the median across projects.
Exit status and ordered diagnostics matched in both modes. The full output hashes matched as well.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.58 → 71.79 (+1.71%) | 1875.7 → 1841.7 (-1.81%) | 1030.9 → 1069.3 (+3.73%) | Match |
| xstate-main | 5.28 → 5.32 (+0.62%) | 223.5 → 214.8 (-3.90%) | 116.7 → 118.9 (+1.90%) | Match |
| webpack | 9.08 → 9.21 (+1.45%) | 442.1 → 427.0 (-3.43%) | 153.5 → 157.2 (+2.42%) | Match |
| mui-docs | 33.55 → 34.72 (+3.50%) | 1419.3 → 1398.5 (-1.47%) | 1038.7 → 1072.5 (+3.26%) | Match |
| Compiler | 1.47 → 1.47 (-0.16%) | 73.6 → 73.6 (-0.04%) | 64.4 → 61.0 (-5.34%) | Match |
| Compiler-Unions | 2.51 → 2.44 (-2.62%) | 78.6 → 78.3 (-0.37%) | 89.2 → 91.1 (+2.18%) | Match |
| cal-diy | 27.19 → 27.24 (+0.18%) | 1555.9 → 1520.3 (-2.29%) | 651.0 → 684.1 (+5.09%) | Match |
| formbricks-web | 36.18 → 36.45 (+0.75%) | 1714.9 → 1682.4 (-1.89%) | 713.1 → 749.4 (+5.08%) | Match |
| supabase-studio | 39.58 → 40.15 (+1.43%) | 1423.6 → 1401.4 (-1.57%) | 747.1 → 828.5 (+10.89%) | Match |
| t3code-server | 30.11 → 30.55 (+1.46%) | 1408.2 → 1390.3 (-1.27%) | 625.9 → 660.8 (+5.57%) | Match |
| mikro-orm | 36.92 → 37.16 (+0.66%) | 1439.9 → 1428.7 (-0.78%) | 557.9 → 604.3 (+8.31%) | Match |
| next-packages-next | 15.07 → 15.14 (+0.48%) | 578.4 → 559.1 (-3.34%) | 227.2 → 239.4 (+5.37%) | Match |
| next-root | 16.49 → 17.06 (+3.49%) | 438.1 → 417.9 (-4.59%) | 392.5 → 394.5 (+0.51%) | Match |
| storybook | 8.49 → 8.55 (+0.76%) | 425.5 → 412.0 (-3.19%) | 166.3 → 171.6 (+3.23%) | Match |
| nuxt | 8.66 → 8.70 (+0.47%) | 426.6 → 404.4 (-5.19%) | 188.4 → 190.0 (+0.86%) | Match |
| playwright | 6.44 → 6.50 (+0.94%) | 406.9 → 397.2 (-2.40%) | 123.0 → 127.0 (+3.24%) | Match |
| drizzle-orm | 1.48 → 1.47 (-0.83%) | 93.1 → 90.7 (-2.60%) | 45.1 → 45.6 (+1.10%) | Match |
| typeorm | 6.71 → 6.76 (+0.74%) | 226.6 → 227.0 (+0.19%) | 177.0 → 178.8 (+1.05%) | Match |
| date-fns | 2.86 → 2.57 (-10.14%) | 132.9 → 131.5 (-1.07%) | 154.4 → 133.0 (-13.86%) | Match |
| opencode-core | 21.68 → 21.95 (+1.23%) | 1601.3 → 1579.5 (-1.36%) | 779.4 → 830.4 (+6.54%) | Match |
| lobehub | 154.61 → 156.02 (+0.91%) | 5723.9 → 5662.3 (-1.08%) | 3984.7 → 4055.8 (+1.78%) | Match |
| sentry | 73.68 → 74.94 (+1.71%) | 1914.7 → 1878.4 (-1.90%) | 1096.0 → 1149.3 (+4.86%) | Match |

The median elapsed change across projects was +3.24%. It was
+4.27% after combining each adjacent pair of opposite run orders
with the geometric mean of their ratios and taking medians. The time
measurements include startup and can vary with other activity on the host.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | +1.71% | -1.81% | +3.73% | +2.02% | 4/5 |
| xstate-main | +0.62% | -3.90% | +1.90% | +1.53% | 5/5 |
| webpack | +1.45% | -3.43% | +2.42% | +4.29% | 5/5 |
| mui-docs | +3.50% | -1.47% | +3.26% | +4.36% | 4/5 |
| Compiler | -0.16% | -0.04% | -5.34% | -2.23% | 0/5 |
| Compiler-Unions | -2.62% | -0.37% | +2.18% | +2.43% | 4/5 |
| cal-diy | +0.18% | -2.29% | +5.09% | +4.83% | 5/5 |
| formbricks-web | +0.75% | -1.89% | +5.08% | +4.72% | 4/5 |
| supabase-studio | +1.43% | -1.57% | +10.89% | +10.38% | 5/5 |
| t3code-server | +1.46% | -1.27% | +5.57% | +5.13% | 5/5 |
| mikro-orm | +0.66% | -0.78% | +8.31% | +8.87% | 5/5 |
| next-packages-next | +0.48% | -3.34% | +5.37% | +4.67% | 4/5 |
| next-root | +3.49% | -4.59% | +0.51% | +1.66% | 3/5 |
| storybook | +0.76% | -3.19% | +3.23% | +3.16% | 5/5 |
| nuxt | +0.47% | -5.19% | +0.86% | -0.40% | 2/5 |
| playwright | +0.94% | -2.40% | +3.24% | +4.24% | 4/5 |
| drizzle-orm | -0.83% | -2.60% | +1.10% | -1.66% | 2/5 |
| typeorm | +0.74% | +0.19% | +1.05% | +6.00% | 4/5 |
| date-fns | -10.14% | -1.07% | -13.86% | -9.12% | 0/5 |
| opencode-core | +1.23% | -1.36% | +6.54% | +8.22% | 5/5 |
| lobehub | +0.91% | -1.08% | +1.78% | +0.19% | 4/5 |
| sentry | +1.71% | -1.90% | +4.86% | +4.64% | 4/5 |

The synthetic diagnostic build ran ten measured pairs per mode. Both
binaries reported the same 40 TS2322 errors in each run.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| diagnostics | 1.37 → 1.36 (-0.85%) | 103.9 → 66.1 (-36.35%) | 34.1 → 33.9 (-0.58%) | Match |

#### Repeating the largest increases

The four largest median time increases and the only peak RSS increase
were measured again at the default checker count. Each project had
one warmup pair and 16 new alternating pairs. These runs are excluded
from the catalog summary. Output and exit status matched. In the
order-balanced comparison all five were slower. The TypeORM RSS
difference fell to +0.06%.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| supabase-studio | — | -1.20% | +9.97% | +10.41% | 7/8 |
| t3code-server | — | -1.51% | +6.87% | +6.59% | 8/8 |
| mikro-orm | — | -1.24% | +4.72% | +5.03% | 8/8 |
| typeorm | — | +0.06% | +1.22% | +1.82% | 8/8 |
| opencode-core | — | -1.22% | +6.62% | +3.92% | 8/8 |

### Destructors after mutation and recycling

The symbol proxy case `name_proxy_uses_the_outer_table_region` revealed an
invalid pointer at region destruction in version 50. A smaller case,
`region_drops_the_last_value_after_interior_writes`, also failed under
Miri on version 51. Both used the same allocator. It reborrowed an
intermediate mutable reference for a drop entry, then borrowed it again
for the shared handle or slice. Writing through a `Cell` in that shared
value invalidated the earlier pointer under Stacked Borrows. The failure
surfaced when `drop_in_place` used the entry at teardown.

Version 52 writes each value through the original allocation pointer and
registers that pointer before forming a shared reference. Both ordinary
and scratch allocations use the same sequence, including vectors moved
into the arena. Recycled single values already used the original pointer.
The regression replaces three owned references through interior writes
and checks that the displaced and final values are each released once.

The free list has a separate requirement. When recycling a block, the
region finds its drop entry by address. A zero-sized value could take
the address of the next nonempty slice. The search checks single values
first, so freeing that slice could remove the zero-sized destructor and
leave a stale entry pointing into recycled storage. The regression
`zero_sized_destructors_have_distinct_drop_entries` caught the collision
on version 52 with both pointer representations before attempting a
free.

Version 54 reserves one aligned byte for an allocation of a zero-sized
type with a destructor. The test releases two owned references by
recycling a slice, then checks that destruction of the region drops
the three zero-sized markers. The extra space is per allocation, even
for a slice of such values. Other element types retain their layouts.

### Profiling the read guards

The version 50 time profile of supabase-studio contained 10,612 samples
against 10,171 in the baseline. Of 261 samples in read-guard acquisition,
237 came from hashed symbol-table lookup. Of those, 228 passed through
`get_property_of_type_ex`. The earlier
[lookup study](perf-symbol-map-lookups.md) preceded synchronization.

Version 53 puts a second copy of the 32-bit name filter outside the
checked borrow. It updates the atomic copy during insertion and copies
it when cloning the table. Deletion can leave surplus bits. A possible
hit still takes the guard and checks the full key. A negative test
skips the guard. The extra field grows the table on 64-bit targets from
24 to 32 bytes with compressed pointers and from 32 to 40 with plain
pointers. Versions 52 and 53 both include the first destructor fix
and predate the zero-sized allocation fix.

The eight-project comparison used a warmup, two measured single-checker
pairs and eight measured default pairs. It matched exit status and
diagnostics. The extra filter helped supabase-studio in every pair of
opposite orders, but peak RSS increased on all eight projects after
balancing the order. Across projects the balanced medians were −0.01%
for instructions, +0.36% for RSS and +0.34% for elapsed time. The
working tree keeps the smaller representation and the checked lookup.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | -0.71% | +0.28% | -0.19% | +1.54% | 3/4 |
| webpack | +0.14% | +2.33% | +4.62% | +5.03% | 3/4 |
| Compiler | +0.04% | +0.59% | +1.97% | +2.28% | 4/4 |
| supabase-studio | -0.16% | +0.34% | -5.21% | -3.76% | 0/4 |
| t3code-server | -0.01% | +0.01% | -1.49% | -2.48% | 1/4 |
| mikro-orm | 0.00% | +0.20% | -1.99% | -1.43% | 1/4 |
| typeorm | +0.10% | 0.00% | -0.52% | -0.85% | 2/4 |
| opencode-core | -0.81% | +0.57% | -0.78% | +3.12% | 3/4 |

### Verification of version 54

The reference in the workspace was at a different revision. A separate
checkout at the pinned TypeScript 7.1.2 commit
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7` supplied the fixtures and
Go compiler. The six baseline modes covered 15,854 variants with no new
differences, crashes or timeouts. Three known differences remain. The
recursion shadow run covered 172 cases with no differences. Go fourslash
passed 4,243 and skipped 408.

The default integration suites passed 921 cases and ignored seven. The
CLI suite passed 168. The regression harness passed 260 runs across its
two modes. The core, AST, checker and compiler suites passed 356 with
plain pointers and 366 with the shared graph, each with one ignored.
The combined overlay case and both lazy-slot fork cases passed. Poisoning
recycled blocks also passed all 101 parser and compiler cases.

Strict Clippy passed for all targets, both with the default features and
with all features enabled. The all-feature and wasm32-wasip1 compiler
checks passed. The positive ownership example compiled and all seven
negative example groups were rejected.

The expanded Miri run passed 12 checker, 13 core and five AST cases.
It used plain pointers with leak detection disabled. The interpreter
warned about exposed provenance in neighboring payload access, free-list
writes and the reconstruction of a symbol link from a key. The run
cannot establish the validity of those address conversions or the
lifetime of a copied graph handle. It does not exercise the compressed
representation.

Nine focused arena cases also passed with Tree Borrows and again with
strict provenance. They cover interior writes, destructor ordering,
cross-thread release and speculative rollback. The free-list write
through an exposed address is outside that strict-provenance run.
Both new regression cases passed in a 32-bit wasm32-wasip1 integration
binary running under Node's WASI runtime. The slice in the recycling
case requests eight-byte alignment even on 32-bit targets, as required
by the free list.

### Version 54 catalog results

The [method](#method) uses matched release builds on an Apple M3 Max.
The comparison against `9cb24ea7c20d` ran after all test and build jobs
finished. For each project and checker count it warmed up both binaries,
then alternated their order. Four measured pairs used one checker for
retired instructions. Ten measured pairs used the default checker count
for peak RSS and elapsed time. Each percentage compares the medians of
the two binaries. The catalog summary is the median across projects.
Exit status and ordered diagnostics matched in both modes. The full output hashes matched as well.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.01 → 71.12 (+0.14%) | 1882.2 → 1843.8 (-2.04%) | 890.5 → 940.7 (+5.64%) | Match |
| xstate-main | 5.29 → 5.32 (+0.56%) | 222.9 → 215.2 (-3.48%) | 116.1 → 118.3 (+1.92%) | Match |
| webpack | 9.08 → 9.21 (+1.48%) | 443.7 → 430.6 (-2.96%) | 148.4 → 154.7 (+4.27%) | Match |
| mui-docs | 32.76 → 33.66 (+2.74%) | 1424.9 → 1400.9 (-1.69%) | 1099.5 → 1117.4 (+1.63%) | Match |
| Compiler | 1.47 → 1.47 (-0.26%) | 73.7 → 73.4 (-0.35%) | 61.4 → 62.6 (+1.89%) | Match |
| Compiler-Unions | 2.51 → 2.44 (-2.59%) | 78.5 → 78.2 (-0.49%) | 90.0 → 91.0 (+1.12%) | Match |
| cal-diy | 26.98 → 27.19 (+0.77%) | 1540.4 → 1511.6 (-1.87%) | 641.5 → 679.5 (+5.91%) | Match |
| formbricks-web | 35.62 → 35.96 (+0.96%) | 1712.1 → 1683.9 (-1.65%) | 733.2 → 765.3 (+4.37%) | Match |
| supabase-studio | 39.68 → 40.09 (+1.04%) | 1425.5 → 1401.0 (-1.72%) | 771.6 → 844.1 (+9.40%) | Match |
| t3code-server | 30.05 → 30.37 (+1.07%) | 1414.7 → 1393.5 (-1.50%) | 628.1 → 668.5 (+6.43%) | Match |
| mikro-orm | 36.75 → 37.30 (+1.52%) | 1447.0 → 1431.7 (-1.06%) | 594.5 → 654.8 (+10.14%) | Match |
| next-packages-next | 15.07 → 15.13 (+0.43%) | 582.5 → 560.7 (-3.73%) | 234.9 → 244.6 (+4.10%) | Match |
| next-root | 16.46 → 16.57 (+0.69%) | 436.3 → 420.4 (-3.65%) | 391.7 → 397.7 (+1.53%) | Match |
| storybook | 8.47 → 8.54 (+0.78%) | 426.5 → 410.3 (-3.80%) | 170.5 → 172.8 (+1.35%) | Match |
| nuxt | 8.63 → 8.67 (+0.49%) | 426.9 → 404.5 (-5.24%) | 187.5 → 196.1 (+4.62%) | Match |
| playwright | 6.43 → 6.49 (+0.94%) | 403.5 → 391.6 (-2.95%) | 125.5 → 131.2 (+4.55%) | Match |
| drizzle-orm | 1.47 → 1.47 (-0.61%) | 93.1 → 90.7 (-2.57%) | 45.2 → 44.6 (-1.31%) | Match |
| typeorm | 6.69 → 6.74 (+0.76%) | 227.2 → 226.3 (-0.41%) | 168.7 → 176.9 (+4.85%) | Match |
| date-fns | 2.85 → 2.56 (-10.17%) | 132.9 → 131.2 (-1.25%) | 138.1 → 114.2 (-17.28%) | Match |
| opencode-core | 21.68 → 21.93 (+1.14%) | 1601.4 → 1580.5 (-1.30%) | 867.3 → 916.4 (+5.67%) | Match |
| lobehub | 154.60 → 156.19 (+1.03%) | 5716.1 → 5665.2 (-0.89%) | 4134.5 → 4287.9 (+3.71%) | Match |
| sentry | 73.25 → 75.02 (+2.42%) | 1911.2 → 1882.0 (-1.52%) | 1274.8 → 1317.1 (+3.32%) | Match |

The median elapsed change across projects was +4.18%. It was
+3.11% after combining each adjacent pair of opposite run orders
with the geometric mean of their ratios and taking medians. The time
measurements include startup and can vary with other activity on the host.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | +0.14% | -2.04% | +5.64% | +5.31% | 5/5 |
| xstate-main | +0.56% | -3.48% | +1.92% | +3.63% | 5/5 |
| webpack | +1.48% | -2.96% | +4.27% | +1.18% | 5/5 |
| mui-docs | +2.74% | -1.69% | +1.63% | -2.19% | 2/5 |
| Compiler | -0.26% | -0.35% | +1.89% | +2.83% | 4/5 |
| Compiler-Unions | -2.59% | -0.49% | +1.12% | +1.58% | 4/5 |
| cal-diy | +0.77% | -1.87% | +5.91% | +5.78% | 5/5 |
| formbricks-web | +0.96% | -1.65% | +4.37% | +5.01% | 5/5 |
| supabase-studio | +1.04% | -1.72% | +9.40% | +10.46% | 5/5 |
| t3code-server | +1.07% | -1.50% | +6.43% | +6.15% | 5/5 |
| mikro-orm | +1.52% | -1.06% | +10.14% | +9.89% | 5/5 |
| next-packages-next | +0.43% | -3.73% | +4.10% | +4.15% | 5/5 |
| next-root | +0.69% | -3.65% | +1.53% | +0.65% | 3/5 |
| storybook | +0.78% | -3.80% | +1.35% | +1.44% | 4/5 |
| nuxt | +0.49% | -5.24% | +4.62% | +5.65% | 5/5 |
| playwright | +0.94% | -2.95% | +4.55% | +3.39% | 4/5 |
| drizzle-orm | -0.61% | -2.57% | -1.31% | -0.09% | 2/5 |
| typeorm | +0.76% | -0.41% | +4.85% | +2.10% | 4/5 |
| date-fns | -10.17% | -1.25% | -17.28% | -15.75% | 0/5 |
| opencode-core | +1.14% | -1.30% | +5.67% | +6.83% | 5/5 |
| lobehub | +1.03% | -0.89% | +3.71% | +1.74% | 4/5 |
| sentry | +2.42% | -1.52% | +3.32% | +2.70% | 4/5 |

The synthetic diagnostic build ran ten measured pairs per mode. Both
binaries reported the same 40 TS2322 errors in each run.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| diagnostics | 1.37 → 1.36 (-0.87%) | 103.7 → 66.7 (-35.69%) | 34.1 → 34.1 (-0.07%) | Match |

#### Elapsed time with one checker

I also compared the two checker counts using the original run records.
Both columns for each checker count use the same opposite-order pairs.
The single-checker runs have just two such pairs of ratios per project
and the default runs have five. Elapsed time rose on 18 of 22 projects
with one checker and on 19 with the default count. The similar median
increases show that parallel scheduling alone cannot explain the cost.
On supabase-studio the increase was larger with the default count.

| Project | One checker instructions | One checker elapsed | Default instructions | Default elapsed |
| --- | ---: | ---: | ---: | ---: |
| vscode | +0.41% | +6.55% | +1.04% | +5.31% |
| xstate-main | +0.58% | -0.68% | +0.82% | +3.63% |
| webpack | +2.05% | +2.79% | +1.55% | +1.18% |
| mui-docs | +3.65% | +6.18% | +2.36% | -2.19% |
| Compiler | -0.25% | -0.97% | +0.37% | +2.83% |
| Compiler-Unions | -2.58% | -0.71% | -1.93% | +1.58% |
| cal-diy | +1.68% | +4.32% | +1.76% | +5.78% |
| formbricks-web | +1.64% | +6.77% | +0.95% | +5.01% |
| supabase-studio | +1.06% | +4.33% | +1.64% | +10.46% |
| t3code-server | +0.98% | +5.57% | +1.19% | +6.15% |
| mikro-orm | +1.52% | +9.40% | +1.15% | +9.89% |
| next-packages-next | +0.34% | +4.44% | +0.63% | +4.15% |
| next-root | +0.57% | +2.39% | +1.31% | +0.65% |
| storybook | +0.78% | +2.68% | +1.21% | +1.44% |
| nuxt | +0.49% | +1.17% | +1.96% | +5.65% |
| playwright | +0.21% | +2.66% | +1.20% | +3.39% |
| drizzle-orm | -0.68% | +1.17% | -1.48% | -0.09% |
| typeorm | +0.77% | +3.25% | +0.71% | +2.10% |
| date-fns | -10.17% | -6.58% | -9.02% | -15.75% |
| opencode-core | +0.82% | +3.39% | +1.65% | +6.83% |
| lobehub | +1.14% | +6.47% | +0.49% | +1.74% |
| sentry | +2.41% | +6.00% | +1.79% | +2.70% |
| Median | +0.77% | +3.32% | +1.17% | +3.11% |

#### Repeating the four largest slowdowns in version 54

The four highest elapsed increases received a new warmup and 16 fresh
pairs apiece with the default checker count. The repeats are separate
from the catalog medians. All four used less peak memory and took longer.
Supabase Studio, t3code-server and MikroORM were slower in every pair of
opposite orders. The repeated runs matched diagnostics and exit status.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| cal-diy | — | -1.47% | +3.38% | +4.25% | 7/8 |
| supabase-studio | — | -1.59% | +10.68% | +10.81% | 8/8 |
| t3code-server | — | -1.17% | +5.88% | +4.06% | 8/8 |
| mikro-orm | — | -0.52% | +6.79% | +7.38% | 8/8 |

### Lookup results and temporary type mappers

A synchronized lookup of a matching symbol returned an index, a typed
symbol handle and a fingerprint byte. Only the proxy flag in the byte
matters after the full name comparison. On ARM64 this made the caller
pass a stack address for the result, then read the handle and tag back
from memory. Version 55 uses the top bit of the position for that flag.
Every valid index of a slice of nonzero-sized entries fits below that
bit. Indexing masks the bit off. The symbol handle stays typed throughout.
In the release disassembly, `get_member_hashed` now receives the result
in registers and reserves 48 bytes of stack space, down from 64.

Two private member-table builders now acquire one checked write guard
for the entire construction. The table is allocated before calling the
iterator so any name proxies have the correct owner. The table is first
published after the guard is released. The new integration case checks
duplicate keys, proxy targets, long names, insertion positions and
removal across the inline, linear and indexed representations.

The earlier Supabase Studio profile traced 228 guard acquisitions to
contextual property lookup. Version 56 computes the name hash once per
contextual query and passes the key through nested union and intersection
walks. It uses the existing resolved-object lookup and falls back to the
ordinary checker when that lookup cannot decide. The unfinished-member
guard, full text comparison and index signature rules are unchanged.

Version 58 makes a single-use value responsible for temporary mappers.
An append, prepend or composition records the fresh child and its root.
The only operations available to the caller consume the value and run
the requested instantiation or conditional check. The owner keeps a
mapper if it escaped or belongs to a frozen seed. It never recycles the
borrowed parent. Defaults that refer to just one remaining parameter
store that parameter in the mapper, avoiding the intermediate vector and
arena slice. The public mapper view still presents a one-element slice.

Five checker modules now forbid unsafe code. The audit counts nine fewer
unsafe sites. Recycling is still unsafe inside the mapper implementation
and still relies on the checker recording all escapes. The remaining
conditional scratch lists and inference contexts need separate lifetime
guarantees.

A previous inlining trial used an older mapper representation. The typed
implementation put array decoding on the same path as a simple mapping.
The version 54 binary contains 21 direct branches to the out-of-line
`TypeMapper::map` on ARM64. Version 58 moves array decoding into the
existing helper for less common variants.

Versions 58 and 60 both have one remaining direct branch. This
counts static branch sites in the assembly. It says nothing about how
often a particular call executes at run time.

#### Separating lookup and mapper changes

The six-project screen rotated four builds. Each checker count started
with one warmup per build. A single checker ran two measured rounds and
the default checker count ran eight. Each pair of rounds reversed the
order. The tables give the median of the geometric means of the two
ratios in each pair. All four builds returned identical output bytes and
exit status within every project and mode.

The table changes alone reduced instructions on all six projects. The
complete set through version 58 reduced the instruction median by 0.15%
and raised the elapsed median by 0.28%. The change on cal-diy went the
other way for instructions, up 1.47%. Moving code out of the mapper
did not consistently reduce elapsed time. Version 59 was discarded
after the clone lifetime failure described below.

#### 55 vs 54

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | -1.18% | +0.12% | +0.93% |
| t3code-server | -0.60% | +0.25% | -0.63% |
| mikro-orm | -0.50% | -0.75% | -0.24% |
| cal-diy | -0.08% | +0.18% | +2.85% |
| webpack | -0.12% | -0.88% | -4.46% |
| Compiler | -0.23% | +0.31% | -2.41% |
| Median | -0.37% | +0.15% | -0.44% |

#### 56 vs 55

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | +0.92% | -0.13% | -1.93% |
| t3code-server | +0.08% | +0.30% | +1.10% |
| mikro-orm | +0.44% | -0.49% | -0.69% |
| cal-diy | -0.08% | -0.31% | -1.26% |
| webpack | +0.01% | -0.77% | +3.80% |
| Compiler | -0.06% | -0.23% | -0.75% |
| Median | +0.05% | -0.27% | -0.72% |

#### 58 vs 56

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | -1.38% | +0.37% | +0.76% |
| t3code-server | +0.32% | +0.22% | +0.63% |
| mikro-orm | -0.67% | +1.23% | +2.04% |
| cal-diy | +1.63% | -0.21% | -1.18% |
| webpack | +0.02% | +1.36% | -0.41% |
| Compiler | +0.18% | +0.07% | +2.56% |
| Median | +0.10% | +0.29% | +0.69% |

#### 58 vs 54

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | -1.64% | +0.40% | +0.82% |
| t3code-server | -0.20% | +0.17% | +1.70% |
| mikro-orm | -0.73% | +0.04% | +1.70% |
| cal-diy | +1.47% | -0.53% | -0.26% |
| webpack | -0.08% | +0.05% | -1.90% |
| Compiler | -0.11% | +0.15% | -1.68% |
| Median | -0.15% | +0.10% | +0.28% |

### Typed comparison operations

The old signature path took a synchronized read guard, searched a vector
for a closure that captured the relater and the intersection state, and
allocated one in the arena on a miss. The worker path used a second
closure and a once cell. In version 60 the two operations carry the same
typed relater handle and a byte for the intersection flags. Assignability
has its own variant. The public flags and relation keys retain their 32-bit
representation. The conversions are checked and a compile-time assertion
covers all declared bits.

An inference context shrank from 48 to 40 bytes with compressed handles
on 64-bit targets. Its size with plain 64-bit pointers remains 64 bytes.
The 32-bit size remains 40 bytes. The comparison value still contains a
copyable relater handle. This change removes the arena closures and their
cache. It does not bind a retained relater to a checker lifetime.

The first prototype stored a caller-supplied static callback in a thin
wrapper in the source region and copied the wrapper's address when cloning
a context. A new integration case creates the context inside a temporary
region and clones it outside. Reading the callback after dropping the
region passed ordinary Miri because the slab was still mapped. With
`TSRS_ARENA_POISON=1`, Miri reported an invalid retag in
`InferenceContext::external_comparer`. The destructor's fill had
invalidated the pointer. Both clone paths now copy the static callback
into a fresh wrapper in the destination region. This costs one extra
allocation per external context or clone. Internal comparisons do not
use the wrapper.

The outermost recursive comparison restores both paths, clears the
pending keys and restores the expansion flags. A debug assertion checks
this invariant when returning the relater to its pool. Release builds
skip a redundant exclusive borrow and clear. The error state and the
comparison budget are still reset.

The earlier profile also attributed 98 atomic load samples to object
flags. The checker now reads the computed bit and result together for a
cached intersection. Plain unions without intersections or mappings
skip a repeated reduction. A generic or mapped type can return an
already computed result from the first load. Computation that recurses
still reads the current flags before publishing the result.

### Verification of version 60

A separate reference checkout matched the TypeScript 7.1.2 pin
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. The workspace reference
was at another revision. Across 15,854 variants the six baseline modes
reported no new differences, crashes or timeouts. The three known
differences remained. The recursion shadow comparison covered 172
variants. The Go fourslash harness passed 4,243 cases and skipped 408.
The CLI passed all 168 cases. Both modes of the regression script
passed all 260 invocations.

The default integration groups passed 923 cases with seven ignored.
One API test hit its 30-second limit during parallel builds. All three
isolated attempts passed in 4.04 to 5.02 seconds. The complete API and
lifetime group then passed with four test threads and the same timeout.
The four storage-sensitive suites passed 358 with plain pointers and
368 with the shared graph, each with one ignored. Both fork checks and
the combined overlay check passed.

Recycled-memory poisoning covered 101 parser and compiler integration
cases, the external callback clone, and another 158 compiler variants
across six baseline modes. Five symbol tests and all six mapper tests
passed in 32-bit wasm32-wasip1 integration binaries under Node WASI.
Strict Clippy passed on all targets with default and all features. The
all-feature and wasm32-wasip1 compiler checks passed. The valid ownership
example compiled and the compiler rejected all seven invalid groups.

Focused Miri runs passed 13 checker, 13 core and six AST cases using
plain pointers and disabled leak detection. The extra full symbol suite
was stopped during the quadratic index-growth test to free the machine
for benchmarking. That test passed natively in all three configurations.
Miri warned about address-to-pointer conversions in the arena and
symbol links. The results cover neither compressed pointer provenance
nor every path that can retain or recycle a mapper.

### Version 60 catalog results

The [method](#method) uses matched release builds on an Apple M3 Max.
The comparison against `9cb24ea7c20d` ran after all test and build jobs
finished. For each project and checker count it warmed up both binaries,
then alternated their order. Four measured pairs used one checker for
retired instructions. Ten measured pairs used the default checker count
for peak RSS and elapsed time. Each percentage compares the medians of
the two binaries. The catalog summary is the median across projects.
Exit status and ordered diagnostics matched in both modes. The full output hashes matched as well.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.15 → 71.28 (+0.19%) | 1878.3 → 1845.5 (-1.74%) | 1093.3 → 1126.1 (+3.00%) | Match |
| xstate-main | 5.29 → 5.32 (+0.45%) | 223.7 → 214.4 (-4.18%) | 127.1 → 128.6 (+1.18%) | Match |
| webpack | 9.08 → 9.20 (+1.35%) | 441.8 → 426.0 (-3.59%) | 160.3 → 167.3 (+4.36%) | Match |
| mui-docs | 33.29 → 33.76 (+1.43%) | 1416.1 → 1402.6 (-0.95%) | 1125.2 → 1146.4 (+1.89%) | Match |
| Compiler | 1.47 → 1.47 (-0.33%) | 73.6 → 73.6 (+0.07%) | 62.7 → 60.5 (-3.47%) | Match |
| Compiler-Unions | 2.51 → 2.44 (-2.82%) | 78.6 → 78.5 (-0.22%) | 91.6 → 91.4 (-0.23%) | Match |
| cal-diy | 27.04 → 27.34 (+1.11%) | 1540.7 → 1520.6 (-1.31%) | 723.7 → 739.3 (+2.16%) | Match |
| formbricks-web | 36.21 → 36.71 (+1.39%) | 1711.3 → 1680.5 (-1.80%) | 798.3 → 811.1 (+1.60%) | Match |
| supabase-studio | 39.57 → 40.90 (+3.36%) | 1419.0 → 1401.4 (-1.24%) | 807.4 → 870.1 (+7.77%) | Match |
| t3code-server | 30.23 → 30.56 (+1.09%) | 1420.2 → 1394.5 (-1.81%) | 680.3 → 718.5 (+5.61%) | Match |
| mikro-orm | 36.80 → 37.23 (+1.16%) | 1441.6 → 1425.0 (-1.15%) | 621.4 → 668.9 (+7.65%) | Match |
| next-packages-next | 15.09 → 15.28 (+1.24%) | 579.9 → 561.4 (-3.19%) | 237.9 → 248.3 (+4.41%) | Match |
| next-root | 16.69 → 17.27 (+3.49%) | 439.4 → 422.5 (-3.84%) | 423.6 → 425.6 (+0.46%) | Match |
| storybook | 8.54 → 8.60 (+0.65%) | 426.4 → 411.3 (-3.54%) | 171.6 → 175.7 (+2.37%) | Match |
| nuxt | 8.73 → 8.77 (+0.41%) | 425.1 → 405.4 (-4.64%) | 194.6 → 196.4 (+0.94%) | Match |
| playwright | 6.53 → 6.48 (-0.75%) | 405.7 → 393.2 (-3.07%) | 125.1 → 134.6 (+7.58%) | Match |
| drizzle-orm | 1.50 → 1.49 (-0.65%) | 93.1 → 90.7 (-2.52%) | 45.4 → 45.4 (+0.16%) | Match |
| typeorm | 6.72 → 6.77 (+0.73%) | 226.9 → 226.9 (-0.03%) | 170.8 → 173.1 (+1.36%) | Match |
| date-fns | 2.95 → 2.61 (-11.45%) | 133.1 → 131.9 (-0.90%) | 143.9 → 116.8 (-18.81%) | Match |
| opencode-core | 21.86 → 21.88 (+0.12%) | 1601.9 → 1579.3 (-1.41%) | 864.1 → 907.7 (+5.05%) | Match |
| lobehub | 154.68 → 155.47 (+0.51%) | 5717.6 → 5656.6 (-1.07%) | 4205.3 → 4332.7 (+3.03%) | Match |
| sentry | 73.79 → 75.15 (+1.85%) | 1916.4 → 1884.5 (-1.67%) | 1568.7 → 1610.0 (+2.63%) | Match |

The median elapsed change across projects was +2.27%. It was
+2.22% after combining each adjacent pair of opposite run orders
with the geometric mean of their ratios and taking medians. The time
measurements include startup and can vary with other activity on the host.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | +0.19% | -1.74% | +3.00% | +2.65% | 5/5 |
| xstate-main | +0.45% | -4.18% | +1.18% | +1.45% | 4/5 |
| webpack | +1.35% | -3.59% | +4.36% | +2.63% | 3/5 |
| mui-docs | +1.43% | -0.95% | +1.89% | +2.32% | 4/5 |
| Compiler | -0.33% | +0.07% | -3.47% | -3.22% | 2/5 |
| Compiler-Unions | -2.82% | -0.22% | -0.23% | -0.53% | 1/5 |
| cal-diy | +1.11% | -1.31% | +2.16% | +1.18% | 3/5 |
| formbricks-web | +1.39% | -1.80% | +1.60% | +2.12% | 4/5 |
| supabase-studio | +3.36% | -1.24% | +7.77% | +8.47% | 5/5 |
| t3code-server | +1.09% | -1.81% | +5.61% | +4.95% | 5/5 |
| mikro-orm | +1.16% | -1.15% | +7.65% | +7.09% | 5/5 |
| next-packages-next | +1.24% | -3.19% | +4.41% | +7.61% | 4/5 |
| next-root | +3.49% | -3.84% | +0.46% | -4.48% | 2/5 |
| storybook | +0.65% | -3.54% | +2.37% | +1.79% | 5/5 |
| nuxt | +0.41% | -4.64% | +0.94% | +0.55% | 3/5 |
| playwright | -0.75% | -3.07% | +7.58% | +6.81% | 5/5 |
| drizzle-orm | -0.65% | -2.52% | +0.16% | +1.38% | 4/5 |
| typeorm | +0.73% | -0.03% | +1.36% | +1.10% | 5/5 |
| date-fns | -11.45% | -0.90% | -18.81% | -20.67% | 0/5 |
| opencode-core | +0.12% | -1.41% | +5.05% | +4.10% | 5/5 |
| lobehub | +0.51% | -1.07% | +3.03% | +3.47% | 5/5 |
| sentry | +1.85% | -1.67% | +2.63% | +3.11% | 4/5 |

The synthetic diagnostic build ran ten measured pairs per mode. Both
binaries reported the same 40 TS2322 errors in each run.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| diagnostics | 1.37 → 1.36 (-0.83%) | 105.4 → 65.1 (-38.23%) | 34.4 → 33.9 (-1.50%) | Match |

#### Comparison by checker count

These are the same runs paired in blocks of opposite order. The single
checker elapsed median rose 3.78%. Increases also appeared with one
checker on all four projects selected below for their elapsed time.
Contention between checkers cannot account for the entire difference.

| Project | One checker instructions | One checker elapsed | Default instructions | Default elapsed |
| --- | ---: | ---: | ---: | ---: |
| vscode | +0.52% | +6.48% | +0.84% | +2.65% |
| xstate-main | -0.38% | +2.49% | +0.89% | +1.45% |
| webpack | +1.37% | +3.93% | +1.81% | +2.63% |
| mui-docs | +1.49% | +2.34% | +1.80% | +2.32% |
| Compiler | -0.32% | +0.58% | +0.28% | -3.22% |
| Compiler-Unions | -2.82% | -0.33% | -1.79% | -0.53% |
| cal-diy | +0.76% | +3.38% | +1.03% | +1.18% |
| formbricks-web | +0.91% | +5.66% | +0.11% | +2.12% |
| supabase-studio | +2.50% | +6.05% | +2.08% | +8.47% |
| t3code-server | +0.82% | +6.80% | +0.83% | +4.95% |
| mikro-orm | +0.81% | +8.42% | +0.48% | +7.09% |
| next-packages-next | +1.23% | +5.76% | +0.45% | +7.61% |
| next-root | +2.03% | +4.40% | +0.81% | -4.48% |
| storybook | +1.82% | +4.20% | +1.25% | +1.79% |
| nuxt | +0.40% | +2.41% | +1.57% | +0.55% |
| playwright | -0.69% | +3.59% | +1.66% | +6.81% |
| drizzle-orm | -0.67% | +0.45% | -1.55% | +1.38% |
| typeorm | +0.15% | +2.85% | +0.93% | +1.10% |
| date-fns | -9.76% | -6.30% | -8.86% | -20.67% |
| opencode-core | +0.38% | +3.63% | +1.04% | +4.10% |
| lobehub | +0.52% | +5.95% | -0.37% | +3.47% |
| sentry | +2.24% | +7.60% | +1.48% | +3.11% |
| Median | +0.64% | +3.78% | +0.87% | +2.22% |

#### Repeating the largest increases in version 60

The four largest elapsed increases and every peak memory increase were
measured again at the default checker count with one warmup and 16 new
pairs per project. All four elapsed increases persisted. Supabase Studio
took longer in every block of opposite run orders. Peak RSS on Compiler
rose 0.05% in this run after rising 0.07% in the first. Its elapsed
change reversed sign. Every exit status and diagnostic result matched.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compiler | — | +0.05% | +2.68% | +3.42% | 6/8 |
| supabase-studio | — | -1.43% | +7.35% | +6.78% | 8/8 |
| t3code-server | — | -1.62% | +3.25% | +3.11% | 7/8 |
| mikro-orm | — | -0.14% | +3.82% | +3.66% | 7/8 |
| playwright | — | -3.39% | +4.88% | +6.80% | 5/8 |

#### Comparing version 60 directly with version 54

Separate runs against the original cannot isolate the effect of this
round. The six projects from the four-build screen were run again, with
version 54 as the baseline and version 60 as the candidate. One warmup
pair preceded four measured single-checker and ten measured default
pairs. Outputs and exit status matched throughout.

The median changes across these projects were +0.24% instructions,
+0.06% RSS and +2.52% elapsed. Balancing run order gave +0.04%, +0.05%
and +1.10%. No project was slower in every block. Compiler used more
memory in all ten pairs. These measurements show no overall speed gain
from this round on the selected projects.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | +0.65% | +0.39% | +5.45% | -0.03% | 2/5 |
| Compiler | -0.16% | +0.42% | +3.38% | -0.88% | 2/5 |
| cal-diy | +0.81% | +0.03% | +4.35% | +4.76% | 4/5 |
| supabase-studio | +1.09% | -0.01% | +1.67% | +2.62% | 3/5 |
| t3code-server | -0.67% | 0.00% | -0.19% | +2.23% | 3/5 |
| mikro-orm | -0.66% | +0.10% | -0.47% | -0.43% | 2/5 |

### Direct symbol lookup experiment

A release profile had 41 samples in `SymbolMap::full_entries`.
In version 60 the ARM64 lookup calls this helper after an earlier match
already established that the buffer had four, eight or sixteen entries.
Version 61 scanned each buffer up to the live count in that match. It
retained the full key comparison and the fallback for hash collisions.

The separate call disappeared and the stack frame fell from 80 to 32
bytes. Loop expansion increased the disassembled function from 214 to
516 instructions. The AST suite passed 51 cases in each of four
configurations. Miri passed 15 symbol tests with plain pointers. The
quadratic index-growth case ran natively.

Four single-checker and ten default pairs per project compared this
change directly with version 60 after one warmup. Instructions fell
on five of six projects. On cal-diy they rose by 3.20%. The median
changes were −0.16% for instructions, +0.03% for peak memory and
−0.49% for elapsed time. Ordered diagnostics, raw output and exit
status matched within every project and mode.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | -0.73% | +0.53% | -0.68% | +3.81% | 3/5 |
| Compiler | -0.16% | -0.17% | -2.95% | -3.00% | 0/5 |
| cal-diy | +3.20% | -0.24% | -0.30% | -1.04% | 2/5 |
| supabase-studio | -0.09% | -0.03% | +7.56% | +0.94% | 3/5 |
| t3code-server | -0.27% | +0.10% | -0.70% | -2.36% | 1/5 |
| mikro-orm | -0.16% | +0.36% | +0.97% | +0.84% | 3/5 |

The three projects with the largest increases in instructions, memory
or elapsed time were measured again with 12 single-checker and 16 default
pairs. The repeated elapsed medians fell on all three projects. Instruction
medians rose on two. Counts on cal-diy clustered around 27.1 and 28.0
billion, including variation within a single build across runs. Only five
of the 12 cal-diy pairs and six of the 12 Supabase Studio pairs had higher
counts in the experiment. This leaves the instruction effect uncertain.
The working tree omits this experiment given its increased code size and
mixed measurements.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | -0.30% | +0.08% | -1.04% | -1.34% | 3/8 |
| cal-diy | +1.57% | -0.48% | -1.07% | -1.19% | 2/8 |
| supabase-studio | +1.54% | -0.07% | -1.31% | -1.17% | 1/8 |

### Typed links and region slabs

The source inventory fell from 244 sites and lifetime escapes in version 60
to 231 in version 62 and 210 in version 64. Version 65 keeps that count and
removes the plain symbol payload address conversion on 64-bit targets.

The first candidate removes the unused public `Region::adopt_owner`. It
could insert an arbitrary address inside another region's registered range
and hide the original range from later owner lookups. The registry now
tracks only chunks. Size rounding is checked before carving a chunk or
allocating a slab. A query at the largest address wraps below all valid
registry starts. Ownership of a chunk still cannot prove that an individual
slot is live after a rewind or reuse.

Version 64 replaces manual slab reference counts and raw box conversions
with [shared ownership through Arc](https://doc.rust-lang.org/std/sync/struct.Arc.html).
Each carved chunk keeps a reference alongside the allocating thread's
cursor. The last reference runs the slab destructor, even if it belongs to
another thread. A slab that contained a retired chunk stays retired. Poison
mode and an unwind during cleanup deliberately retain the backing storage.
The cache holds pointers directly. Final deallocation and the operating
system's virtual memory operations still require unsafe code.

The typed header constructor registers the complete allocation for
destruction before returning a handle to its first field. The compiler no
longer exposes the general `P::cast`, `P::from_key`, `P::from_key_opt`,
`P::pack`, `P::pack_opt`, `P::unpack` or `P::unpack_opt` paths.
Node and type headers remain 24 bytes. Plain 64-bit nodes keep their
parent and 19 metadata bits in a pointer atomic. The address transformation
uses [map_addr](https://doc.rust-lang.org/std/primitive.pointer.html#method.map_addr)
and retains the original pointer's provenance. The plain layout still
requires 8-byte alignment and addresses below 2⁴⁸. The generator emits a
checked decoder for every payload tag. Four-byte pointers leave room for
the kind and payload tag directly in the header. A 32-bit type also has
room for both a symbol pointer and an alias pointer.

On compressed builds, a symbol's parent or table and its flags still fit
in one atomic word. Plain builds keep the pointer and its discriminant in
one atomic pointer and use a separate cell for flags. Only the binder or
the checker that owns a symbol may write it. This layout relies on that
single-writer contract. An ordinary plain 64-bit symbol now allocates
its 16-byte data separately and keeps a typed pointer in the 32-byte
header. A shared instance still uses just the header. This adds a second
arena allocation for ordinary symbols in that configuration. Compressed
symbols still use 16 bytes for the header and 16 for the adjacent data.
The latter access, and access to adjacent node and type payloads, still
depend on the arena's exposed provenance.

Version 63 classifies the first byte after an ASCII identifier during the
scan. This keeps Unicode and escape handling and avoids reloading the byte
on the ordinary path. The earlier rejected scanner change classified the
start of a token. The new integration cases cover batch boundaries,
private names, escaped continuations and a truncated input range.

Version 65 also narrows the existing large-union search for contextual
properties. An intersection can be skipped only if every object arm
passes the existing absence checks. If recursive resolution resets
members, the checker visits the entire remaining suffix in order. It
never repeats a lookup that may already have instantiated a type.

### Follow-up measurements of symbol links

The [read guard profile](#profiling-the-read-guards) identified contextual
property lookup as the main source of symbol table read guards. The same
profile showed time spent in the ASCII identifier loop. I compared the changes in stages on six
public projects. Each build ran once to warm up, then twice with one
checker and six times with default parallelism. Each pair of orders ran
in reverse. The tables report the median of the paired geometric means.
Output and exit status matched throughout.

The first typed link expanded a packed word to a Rust enum even when the
caller read only the flags. Version 62 retired more instructions on all
six projects. The scanner and slab changes had mixed effects. Version 65
preserved plain symbol pointer provenance through the full lookup. Its
additional intersection check also produced mixed results.

#### 62 vs 60

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | +0.64% | -0.02% | +1.34% |
| t3code-server | +0.66% | -0.53% | +0.97% |
| mikro-orm | +0.31% | -0.46% | +3.02% |
| cal-diy | +1.63% | +0.51% | +1.29% |
| webpack | +0.79% | +0.75% | +2.60% |
| Compiler | +0.47% | -0.18% | -0.88% |
| Median | +0.65% | -0.10% | +1.32% |

#### 63 vs 62

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | +1.85% | +0.10% | +0.03% |
| t3code-server | +0.98% | -0.11% | -0.36% |
| mikro-orm | -0.02% | -0.61% | -2.65% |
| cal-diy | +0.58% | -1.02% | -0.22% |
| webpack | -0.10% | -0.57% | +0.59% |
| Compiler | -0.15% | +0.24% | -1.13% |
| Median | +0.28% | -0.34% | -0.29% |

#### 64 vs 63

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | -1.94% | +0.13% | +0.43% |
| t3code-server | -0.53% | +0.11% | +2.35% |
| mikro-orm | +0.44% | -0.38% | -0.58% |
| cal-diy | -1.66% | -0.41% | +1.55% |
| webpack | +0.60% | -0.70% | -3.92% |
| Compiler | -0.14% | -0.06% | -0.84% |
| Median | -0.34% | -0.22% | -0.07% |

#### 65 vs 64

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | +1.40% | -0.16% | -1.87% |
| t3code-server | -0.50% | +0.32% | -0.61% |
| mikro-orm | -0.43% | +0.80% | +1.02% |
| cal-diy | +0.10% | +0.63% | -0.67% |
| webpack | -0.14% | +0.51% | -1.36% |
| Compiler | +0.04% | +0.08% | +3.04% |
| Median | -0.05% | +0.42% | -0.64% |

Version 66 tried passing the precomputed hash through the remaining
general lookup and accumulating up to four intersection results inline.
All six projects took longer at default parallelism than with version 65.
I dropped both changes. The source patch for this experiment is in the
comparison archive.

#### 66 vs 65

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | -1.77% | +0.33% | +3.04% |
| t3code-server | +0.35% | -0.46% | +0.61% |
| mikro-orm | +0.89% | +0.02% | +1.48% |
| cal-diy | +0.82% | +0.52% | +0.27% |
| webpack | -0.33% | -1.22% | +1.96% |
| Compiler | +0.26% | +0.15% | -1.30% |
| Median | +0.30% | +0.08% | +1.05% |

Version 67 keeps the compressed link in its eight-byte representation
until a caller asks for the target. Constructors and flag setters reject
an attempt to overwrite the discriminant. The public interface only
accepts typed handles. In a second interleaved comparison, versions 60,
65 and 67 ran four measured single-checker and six default repetitions
per project after warmup. Version 67 reduced instructions on five
projects and elapsed time on four relative to 65. Compared with 60,
elapsed time rose most on cal-diy. The median elapsed and peak RSS
differences were both +0.04%. Every output and status matched.

#### 65 vs 60

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | +1.35% | -0.18% | +0.35% |
| t3code-server | +0.58% | +0.59% | +0.07% |
| mikro-orm | +0.73% | -0.08% | +1.64% |
| cal-diy | +1.85% | -0.42% | +1.46% |
| webpack | +0.17% | +0.81% | +1.92% |
| Compiler | +0.37% | -0.23% | +3.91% |
| Median | +0.66% | -0.13% | +1.55% |

#### 67 vs 65

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | -0.21% | +0.15% | -2.55% |
| t3code-server | -1.00% | -0.15% | -1.29% |
| mikro-orm | -0.96% | -0.20% | -1.41% |
| cal-diy | +0.13% | +0.16% | +2.34% |
| webpack | -0.71% | -1.30% | +0.02% |
| Compiler | -0.57% | -0.14% | -0.51% |
| Median | -0.64% | -0.14% | -0.90% |

#### 67 vs 60

| Project | Instructions | Peak RSS | Elapsed |
| --- | ---: | ---: | ---: |
| supabase-studio | +1.13% | -0.12% | +1.54% |
| t3code-server | -0.42% | +0.45% | -1.25% |
| mikro-orm | -0.24% | +0.21% | -0.22% |
| cal-diy | +1.99% | +0.29% | +3.84% |
| webpack | -0.55% | -0.30% | +0.31% |
| Compiler | -0.20% | -0.37% | -3.13% |
| Median | -0.22% | +0.04% | +0.04% |

### Verification of version 67

The test checkout matched the TypeScript pin
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. The primary workspace's
`ts-ref` and installed npm compiler were left unchanged. I compared
mixed contextual unions and intersections using a Go binary built from
the clean pinned checkout. Versions 65, 66 and 67 matched all 152
diagnostics and 1,301 instantiations in each of two runs, with exact
optional property types enabled and disabled.

All 15,854 compiler and conformance variants completed without unexpected
differences. The three existing invalid UTF-8 differences remained.
The pinned Go fourslash harness passed 4,243 cases and skipped 408.
The CLI passed 168 cases, and both modes of the regression harness
passed all 260 runs. The focused recursion and poisoned mapper runs
covered 172 and 158 variants respectively.

The default integration runs passed 933 cases. The focused plain-pointer
and shared-graph configurations passed 367 and 377, with additional
checks for overlays, fork isolation and poisoned storage. The 32-bit
WASI run passed seven AST and six checker cases. The generator reproduced
the formatted AST output from the pinned schema. Formatting, source
checks, Clippy with denied warnings in both configurations, and the
all-targets and WASI checks passed. One positive compile check succeeded
and ten invalid examples were rejected, including forged links, arbitrary
owner registration, removed pointer conversions and escaping views.

Miri passed 50 focused plain-pointer cases with leak checking disabled.
Strict provenance also passed on a subset of eight core and sixteen AST
cases. The earlier version 62 symbol run stopped on the exposed-address
conversion to a neighboring payload. Plain 64-bit symbol lookups now
avoid that conversion. Other Miri cases still warn on adjacent payload
access and free-list writes. The long symbol index growth test ran
natively. These checks do not establish that copied graph handles cannot
outlive the region that allocated them.

### Version 67 catalog results

The [method](#method) uses matched release builds on an Apple M3 Max.
The comparison against `9cb24ea7c20d` ran after all test and build jobs
finished. For each project and checker count it warmed up both binaries,
then alternated their order. Four measured pairs used one checker for
retired instructions. Ten measured pairs used the default checker count
for peak RSS and elapsed time. Each percentage compares the medians of
the two binaries. The catalog summary is the median across projects.
Exit status and ordered diagnostics matched in both modes. The full output hashes matched as well.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.30 → 71.42 (+1.60%) | 1872.7 → 1842.5 (-1.61%) | 890.9 → 924.6 (+3.78%) | Match |
| xstate-main | 5.29 → 5.30 (+0.23%) | 223.2 → 214.5 (-3.90%) | 117.6 → 119.8 (+1.91%) | Match |
| webpack | 9.08 → 9.19 (+1.25%) | 440.9 → 426.4 (-3.29%) | 146.5 → 158.1 (+7.91%) | Match |
| mui-docs | 32.77 → 33.44 (+2.07%) | 1418.5 → 1402.5 (-1.13%) | 1042.7 → 1078.2 (+3.40%) | Match |
| Compiler | 1.47 → 1.46 (-0.49%) | 73.7 → 73.6 (-0.12%) | 61.0 → 61.2 (+0.37%) | Match |
| Compiler-Unions | 2.51 → 2.42 (-3.35%) | 78.6 → 78.5 (-0.18%) | 89.8 → 90.7 (+1.09%) | Match |
| cal-diy | 27.53 → 27.05 (-1.72%) | 1541.6 → 1522.4 (-1.24%) | 632.5 → 658.7 (+4.14%) | Match |
| formbricks-web | 35.61 → 35.71 (+0.30%) | 1710.0 → 1678.2 (-1.86%) | 708.9 → 740.8 (+4.51%) | Match |
| supabase-studio | 40.04 → 39.73 (-0.78%) | 1424.2 → 1403.8 (-1.43%) | 758.4 → 835.7 (+10.19%) | Match |
| t3code-server | 30.21 → 30.50 (+0.96%) | 1413.4 → 1390.7 (-1.61%) | 619.8 → 655.8 (+5.80%) | Match |
| mikro-orm | 36.91 → 36.89 (-0.07%) | 1441.3 → 1408.2 (-2.30%) | 580.0 → 614.9 (+6.01%) | Match |
| next-packages-next | 15.06 → 15.06 (-0.03%) | 578.1 → 562.5 (-2.71%) | 231.7 → 244.6 (+5.57%) | Match |
| next-root | 16.47 → 16.56 (+0.54%) | 437.5 → 419.0 (-4.23%) | 388.7 → 407.6 (+4.86%) | Match |
| storybook | 8.47 → 8.49 (+0.28%) | 424.0 → 408.3 (-3.69%) | 168.5 → 172.4 (+2.30%) | Match |
| nuxt | 8.63 → 8.64 (+0.08%) | 419.9 → 405.4 (-3.45%) | 188.1 → 193.4 (+2.82%) | Match |
| playwright | 6.43 → 6.47 (+0.62%) | 409.2 → 400.1 (-2.21%) | 122.9 → 131.1 (+6.65%) | Match |
| drizzle-orm | 1.48 → 1.46 (-0.95%) | 93.1 → 90.7 (-2.58%) | 45.3 → 44.7 (-1.16%) | Match |
| typeorm | 6.69 → 6.72 (+0.45%) | 226.5 → 225.9 (-0.27%) | 166.6 → 174.4 (+4.66%) | Match |
| date-fns | 2.85 → 2.56 (-10.33%) | 133.1 → 131.7 (-1.06%) | 136.7 → 116.2 (-15.04%) | Match |
| opencode-core | 21.74 → 21.81 (+0.35%) | 1599.7 → 1586.7 (-0.81%) | 801.3 → 889.5 (+11.01%) | Match |
| lobehub | 154.61 → 155.40 (+0.51%) | 5723.1 → 5671.1 (-0.91%) | 4019.7 → 4252.3 (+5.79%) | Match |
| sentry | 73.19 → 73.98 (+1.07%) | 1914.6 → 1881.9 (-1.71%) | 1097.9 → 1145.2 (+4.31%) | Match |

The median elapsed change across projects was +4.41%. It was
+3.15% after combining each adjacent pair of opposite run orders
with the geometric mean of their ratios and taking medians. The time
measurements include startup and can vary with other activity on the host.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | +1.60% | -1.61% | +3.78% | +1.90% | 3/5 |
| xstate-main | +0.23% | -3.90% | +1.91% | +1.20% | 3/5 |
| webpack | +1.25% | -3.29% | +7.91% | +2.94% | 3/5 |
| mui-docs | +2.07% | -1.13% | +3.40% | +0.77% | 4/5 |
| Compiler | -0.49% | -0.12% | +0.37% | +1.19% | 4/5 |
| Compiler-Unions | -3.35% | -0.18% | +1.09% | +1.41% | 4/5 |
| cal-diy | -1.72% | -1.24% | +4.14% | +3.67% | 4/5 |
| formbricks-web | +0.30% | -1.86% | +4.51% | +5.57% | 5/5 |
| supabase-studio | -0.78% | -1.43% | +10.19% | +10.19% | 5/5 |
| t3code-server | +0.96% | -1.61% | +5.80% | +6.24% | 4/5 |
| mikro-orm | -0.07% | -2.30% | +6.01% | +4.80% | 5/5 |
| next-packages-next | -0.03% | -2.71% | +5.57% | +6.23% | 5/5 |
| next-root | +0.54% | -4.23% | +4.86% | +1.36% | 5/5 |
| storybook | +0.28% | -3.69% | +2.30% | +2.16% | 4/5 |
| nuxt | +0.08% | -3.45% | +2.82% | +3.36% | 4/5 |
| playwright | +0.62% | -2.21% | +6.65% | +5.69% | 5/5 |
| drizzle-orm | -0.95% | -2.58% | -1.16% | -0.94% | 2/5 |
| typeorm | +0.45% | -0.27% | +4.66% | +0.99% | 5/5 |
| date-fns | -10.33% | -1.06% | -15.04% | -14.83% | 0/5 |
| opencode-core | +0.35% | -0.81% | +11.01% | +11.29% | 4/5 |
| lobehub | +0.51% | -0.91% | +5.79% | +4.01% | 5/5 |
| sentry | +1.07% | -1.71% | +4.31% | +5.03% | 5/5 |

The synthetic diagnostic build ran ten measured pairs per mode. Both
binaries reported the same 40 TS2322 errors in each run.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| diagnostics | 1.38 → 1.37 (-0.79%) | 104.3 → 65.2 (-37.47%) | 33.6 → 33.6 (0.00%) | Match |

#### Repeating the largest increases in version 67

The four projects with the largest elapsed increases ran again with a
fresh warmup and 16 pairs at default parallelism. Peak RSS fell in all
four comparisons. All four remained slower, even after balancing order.
Supabase Studio was the largest increase at 9.80%, or 10.38% after
balancing. Output and exit status matched throughout.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | — | -3.35% | +4.84% | +4.48% | 6/8 |
| supabase-studio | — | -1.76% | +9.80% | +10.38% | 7/8 |
| playwright | — | -3.59% | +2.20% | +2.37% | 5/8 |
| opencode-core | — | -1.08% | +5.60% | +6.85% | 7/8 |

#### Comparing version 67 directly with version 60

The four projects above and cal-diy ran against version 60 as well.
The comparison used one warmup, four single-checker pairs and twelve
default pairs. Output and exit status matched. Median instructions fell
0.08% on these five projects. Median peak RSS rose 0.14% and median
time rose 0.24%. After balancing order these changes were −0.09%,
−0.23% and +1.19%. No project was slower in all six blocks. The
peak RSS rise on cal-diy persisted in all six blocks.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | +0.20% | -1.15% | +0.44% | +1.54% | 3/6 |
| cal-diy | -0.05% | +0.41% | +0.24% | +1.22% | 4/6 |
| supabase-studio | -1.32% | +0.14% | -0.75% | -0.50% | 3/6 |
| playwright | -0.08% | +0.18% | -0.62% | -0.47% | 3/6 |
| opencode-core | -0.88% | -0.02% | +1.39% | +1.19% | 3/6 |

### Typed checker payloads and compiler owners

Versions 72 and 73 remove the last unsafe block from the checker. The crate
forbids unsafe code. Each of the 20 semantic payload variants contains a
typed handle. Matching the variant yields a borrow, including for embedded
base types. Type flags cannot authorize a projection. A concrete payload
now participates in the compiler's `Send` and `Sync` checks. Following the
additional graph edges required raising the trait recursion limit in the
checker and several consumers.

The old header and variable trailing payload occupied a single allocation.
The new header and record use two arena allocations. The distribution bit
fits beside the discriminant using Rust's
[primitive enum representation](https://doc.rust-lang.org/reference/type-layout.html#primitive-representations-of-enums-with-fields).
The symbol moves to the start of the concrete record. The alias stays
with the flags. The first attempt added eight bytes to each reference,
union and intersection. Placing the symbol in the structured base and
reordering the reference fields avoids those increases. The regular
literal link fits beside the literal tag. These are measured Rust layout
sizes on the compressed 64-bit build, including eight-byte alignment for
arena allocations.

| Record | Previous header and payload | Typed header and record |
| --- | ---: | ---: |
| Anonymous object | 40 B | 40 B |
| Reference | 56 B | 56 B |
| Union or intersection | 48 B | 48 B |
| Type parameter | 56 B | 56 B |
| Literal | 56 B | 56 B |
| Conditional | 72 B | 72 B |
| Intrinsic | 40 B | 48 B |
| String mapping | 32 B | 40 B |

The header alone stays at 24 bytes with compressed and 32-bit pointers.
It grows from 24 to 40 bytes with plain 64-bit pointers. The measurements
below use the default compressed build.

A program now retains the active build region before publication, along
with owners of the config, compiler options and registered source files.
An edited version clones the file owners and replaces the affected entries.
A checker host retains the shared program data. A resolver that outlives
the build retains its own loader and configuration owners. The loader's
mutable region map is private. A host can pass extra unregistered regions to
`ProgramOptions::retain_region` before loading. These travel with the
config through reuse, including on detached resolver paths. Otherwise
the host must retain inputs from inactive unregistered regions. A
duplicate source record owns its mapper identity because its parse
cache entry can be discarded before the program.
A checker retains its allocation and diagnostic regions. A fork retains
inherited regions and the frozen seed takes ownership of its allocation.

The generated AST projections now borrow the node. Source-file accessors,
diagnostic chains and comment iterators also borrow their inputs. This
follows Rust's guidance on [bounding output lifetimes](https://doc.rust-lang.org/nomicon/unbounded-lifetimes.html).
The scanner builds text in a reusable string and copies the result once.
The API index owns immutable preorder records with subtree bounds and
separate sorted indices. A record including its optional tag occupies 24
bytes. A query borrows that index. The session keeps its internal graph
index and only constructs a detached snapshot on demand. Decoded trees
expose borrowed roots, children and text. Printing keeps the original
and decoded owners alive throughout emit.

The old raw block and slice free functions are gone. Reuse now retains
initialized objects in typed, arena-local storage. A temporary conditional
mapper owns up to four target slots. A view takes a snapshot of those
slots, and a deferred branch can retain the original mapping. Ordinary
array mappings preserve their input slices. Returning an escaped or
frozen object cannot make it available to a new mapping. Reuse invalidates
a speculative checkpoint. Poison mode and the shared-object audit disable
reuse. The audit can freeze a thread arena containing idle objects from
an earlier program.

Version 73 also avoids hashing a reference's type arguments twice on a
cache miss. The lookup releases its read guard before creating the
reference. The constructor initializes the symbol, target and resolved
arguments before publication. The insertion uses the hash from lookup.
Equality still compares argument lists, and growth still rehashes the
existing entries. The earlier [memory traffic experiment](perf-memory-traffic-32.md)
changed what each slot stored or how an argument was hashed. This change
keeps both choices and removes duplicate work on the new typed record.

**Remaining boundary.** The checker still depends on the core arena.
`P<T>` is copyable and carries no owner. Borrowing `P::get` cannot prevent
destruction of a separate region owner. The AST still projects adjacent
data, the parser still uses unsafe rewinds, and several allocation helpers
still return static references. A successful range lookup cannot establish
that a slot is live, has the same identity or will survive the borrow.
The [Rust pointer documentation](https://doc.rust-lang.org/std/ptr/index.html#exposed-provenance)
also describes the limitations of recovering a pointer from an address.
These constraints prevent a claim that the full memory model is safe.

### Verification of version 73

The separate TypeScript checkout matched the workspace pin
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. The workspace's existing
reference checkout pointed elsewhere and was left unchanged. The
formatted generated AST matched a fresh run on the pinned schema.

| Check | Result |
| --- | --- |
| Compiler and conformance | 15,854 variants, no unexpected differences, three known invalid UTF-8 differences |
| Go Fourslash | 4,243 passed, 408 skipped |
| CLI integration | 168 passed |
| Regression fixtures in both modes | 260 passed |
| Integration across 16 binaries | 1,157 passed, seven ignored |
| Plain-pointer and shared-graph subsets | 376 and 386 passed respectively, one ignored in each |
| Poisoned integration | 106 passed |
| Recursion shadow and poisoned mapper fixtures | 172 and 158 variants respectively, no unexpected differences |
| WASI on 32-bit pointers | Seven AST and nine checker cases passed |
| Compile checks | Two positive cases compiled and 23 invalid examples were rejected |

The compiler tests retain a command line before loading and a resolver
during normal and unwinding exits. A program edit changes file A, then
B, then A again. Weak owners confirm release of the first edit while the
other current versions and an extra host owner survive the program's
last detached checker host. The conditional mapper case checks both
branches of a deferred type after shorter instantiations.

Miri ran on plain pointers with leak reporting disabled for thread
arenas. It passed 32 enabled arena cases, 14 focused checker cases and
two strict-provenance type cases. A separate negative control required
Miri to diagnose an attempted rewind under a protected borrow. The
earlier version 72 run also passed nine pointer and 16 AST cases, with
12 core and 16 AST cases under strict provenance. These checks do not
cover the compressed address reservation or prove region liveness.

Formatting, source checks, Clippy with warnings denied in default and
all-feature configurations, the all-targets check and the WASI compiler
check passed. The source patch was replayed against `9cb24ea7c20d` and
matched the files used for these checks.

### Short comparisons during the checker migration

Both screens used the same five projects, a warmup, two measured pairs
with one checker and four at the default count. Exit codes and diagnostics
matched. The two screens use different baselines, so their percentages
cannot be subtracted to estimate the impact of a specific change.

Version 70 against `9cb24ea7c20d` reduced peak RSS on all five projects.
The medians were +1.47% instructions, −0.74% peak RSS and +6.15% elapsed.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| webpack | 9.07 → 9.21 (+1.47%) | 436.6 → 426.2 (-2.37%) | 171.6 → 184.0 (+7.19%) | Match |
| supabase-studio | 40.05 → 40.09 (+0.09%) | 1415.5 → 1413.5 (-0.15%) | 919.8 → 976.4 (+6.15%) | Match |
| mikro-orm | 36.75 → 37.60 (+2.32%) | 1446.3 → 1438.1 (-0.57%) | 684.0 → 718.6 (+5.06%) | Match |
| drizzle-orm | 1.47 → 1.46 (-0.91%) | 93.0 → 90.8 (-2.44%) | 44.9 → 43.9 (-2.29%) | Match |
| opencode-core | 21.67 → 22.03 (+1.62%) | 1616.2 → 1604.3 (-0.74%) | 911.6 → 970.9 (+6.51%) | Match |

Version 73 against version 72 includes the host and mapper owner changes,
the shared-object audit fix, hash reuse and the preinitialized reference
payloads. The medians were −0.04% instructions, +0.40% peak RSS and
−0.22% elapsed. Balancing run order changed the elapsed median to +0.90%.
MikroORM was slower in all four pairs. The higher Drizzle instruction
count appeared in only one of two pairs. These samples do not establish
a speedup for the reference cache.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| webpack | 9.27 → 9.26 (-0.04%) | 425.2 → 430.2 (+1.18%) | 165.6 → 162.6 (-1.85%) | Match |
| supabase-studio | 41.09 → 41.07 (-0.04%) | 1406.9 → 1401.6 (-0.37%) | 920.1 → 937.2 (+1.85%) | Match |
| mikro-orm | 37.89 → 37.96 (+0.20%) | 1424.1 → 1429.8 (+0.40%) | 687.0 → 714.5 (+4.01%) | Match |
| drizzle-orm | 1.47 → 1.56 (+6.27%) | 90.9 → 90.8 (-0.13%) | 44.7 → 44.6 (-0.22%) | Match |
| opencode-core | 22.42 → 22.23 (-0.86%) | 1583.4 → 1592.6 (+0.58%) | 959.7 → 946.6 (-1.37%) | Match |

### Version 73 catalog results

The [method](#method) uses matched release builds on an Apple M3 Max.
The comparison against `9cb24ea7c20d` ran after all test and build jobs
finished. For each project and checker count it warmed up both binaries,
then alternated their order. Four measured pairs used one checker for
retired instructions. Ten measured pairs used the default checker count
for peak RSS and elapsed time. Each percentage compares the medians of
the two binaries. The catalog summary is the median across projects.
Exit status and ordered diagnostics matched in both modes. The full output hashes matched as well.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.09 → 71.80 (+1.00%) | 1878.0 → 1839.6 (-2.05%) | 937.5 → 978.4 (+4.36%) | Match |
| xstate-main | 5.28 → 5.37 (+1.62%) | 222.8 → 214.6 (-3.64%) | 115.1 → 118.9 (+3.31%) | Match |
| webpack | 9.08 → 9.27 (+2.04%) | 442.0 → 425.3 (-3.78%) | 153.3 → 156.0 (+1.80%) | Match |
| mui-docs | 32.84 → 33.91 (+3.27%) | 1417.5 → 1405.3 (-0.85%) | 1055.2 → 1115.8 (+5.74%) | Match |
| Compiler | 1.47 → 1.47 (+0.11%) | 73.7 → 73.6 (-0.11%) | 60.6 → 61.8 (+2.09%) | Match |
| Compiler-Unions | 2.51 → 2.47 (-1.60%) | 78.6 → 78.5 (-0.15%) | 90.0 → 91.5 (+1.73%) | Match |
| cal-diy | 27.57 → 27.54 (-0.10%) | 1538.3 → 1508.7 (-1.93%) | 644.3 → 693.1 (+7.57%) | Match |
| formbricks-web | 36.15 → 36.26 (+0.32%) | 1715.5 → 1690.5 (-1.46%) | 720.5 → 778.0 (+7.98%) | Match |
| supabase-studio | 40.14 → 41.03 (+2.23%) | 1425.0 → 1402.7 (-1.56%) | 759.7 → 846.9 (+11.47%) | Match |
| t3code-server | 30.07 → 30.56 (+1.62%) | 1412.9 → 1395.5 (-1.24%) | 617.0 → 679.5 (+10.12%) | Match |
| mikro-orm | 36.92 → 37.76 (+2.27%) | 1428.7 → 1425.8 (-0.20%) | 580.2 → 633.8 (+9.25%) | Match |
| next-packages-next | 15.08 → 15.33 (+1.67%) | 579.2 → 559.9 (-3.32%) | 234.3 → 256.5 (+9.48%) | Match |
| next-root | 16.48 → 16.72 (+1.46%) | 437.9 → 419.4 (-4.22%) | 379.3 → 391.8 (+3.30%) | Match |
| storybook | 8.48 → 8.60 (+1.39%) | 422.1 → 410.9 (-2.66%) | 169.2 → 181.7 (+7.38%) | Match |
| nuxt | 8.64 → 8.72 (+0.84%) | 427.8 → 405.3 (-5.25%) | 185.8 → 196.6 (+5.83%) | Match |
| playwright | 6.43 → 6.54 (+1.66%) | 401.2 → 392.5 (-2.18%) | 125.3 → 137.8 (+9.98%) | Match |
| drizzle-orm | 1.48 → 1.46 (-0.88%) | 93.1 → 90.7 (-2.54%) | 44.7 → 44.8 (+0.16%) | Match |
| typeorm | 6.70 → 6.76 (+0.92%) | 227.0 → 226.7 (-0.14%) | 169.6 → 173.1 (+2.05%) | Match |
| date-fns | 2.86 → 2.57 (-10.30%) | 133.0 → 131.6 (-1.02%) | 138.1 → 115.9 (-16.02%) | Match |
| opencode-core | 21.68 → 22.24 (+2.57%) | 1603.7 → 1581.2 (-1.40%) | 819.1 → 898.1 (+9.65%) | Match |
| lobehub | 154.54 → 158.34 (+2.46%) | 5728.3 → 5713.1 (-0.27%) | 3998.6 → 4202.3 (+5.09%) | Match |
| sentry | 73.72 → 75.42 (+2.31%) | 1912.6 → 1889.1 (-1.23%) | 1159.7 → 1264.6 (+9.04%) | Match |

The median elapsed change across projects was +5.79%. It was
+6.74% after combining each adjacent pair of opposite run orders
with the geometric mean of their ratios and taking medians. The time
measurements include startup and can vary with other activity on the host.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | +1.00% | -2.05% | +4.36% | +4.55% | 5/5 |
| xstate-main | +1.62% | -3.64% | +3.31% | +3.66% | 5/5 |
| webpack | +2.04% | -3.78% | +1.80% | +7.94% | 4/5 |
| mui-docs | +3.27% | -0.85% | +5.74% | +6.46% | 3/5 |
| Compiler | +0.11% | -0.11% | +2.09% | +2.79% | 4/5 |
| Compiler-Unions | -1.60% | -0.15% | +1.73% | +2.89% | 4/5 |
| cal-diy | -0.10% | -1.93% | +7.57% | +6.08% | 4/5 |
| formbricks-web | +0.32% | -1.46% | +7.98% | +8.00% | 5/5 |
| supabase-studio | +2.23% | -1.56% | +11.47% | +10.33% | 5/5 |
| t3code-server | +1.62% | -1.24% | +10.12% | +11.82% | 4/5 |
| mikro-orm | +2.27% | -0.20% | +9.25% | +10.43% | 5/5 |
| next-packages-next | +1.67% | -3.32% | +9.48% | +9.29% | 5/5 |
| next-root | +1.46% | -4.22% | +3.30% | -0.01% | 2/5 |
| storybook | +1.39% | -2.66% | +7.38% | +7.03% | 5/5 |
| nuxt | +0.84% | -5.25% | +5.83% | +11.07% | 5/5 |
| playwright | +1.66% | -2.18% | +9.98% | +11.30% | 4/5 |
| drizzle-orm | -0.88% | -2.54% | +0.16% | +0.28% | 5/5 |
| typeorm | +0.92% | -0.14% | +2.05% | -0.56% | 2/5 |
| date-fns | -10.30% | -1.02% | -16.02% | -19.34% | 0/5 |
| opencode-core | +2.57% | -1.40% | +9.65% | +9.92% | 5/5 |
| lobehub | +2.46% | -0.27% | +5.09% | +3.22% | 5/5 |
| sentry | +2.31% | -1.23% | +9.04% | +7.49% | 5/5 |

The synthetic diagnostic build ran ten measured pairs per mode. Both
binaries reported the same 40 TS2322 errors in each run.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| diagnostics | 1.37 → 1.36 (-0.84%) | 105.2 → 66.7 (-36.65%) | 35.1 → 34.3 (-2.23%) | Match |

#### Repeating the largest increases in version 73

The four largest elapsed increases and all measured peak memory increases ran again with a fresh warmup and 16 pairs at default parallelism. The repeats use the same build and report only the repeated projects.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| supabase-studio | — | -1.34% | +10.89% | +7.10% | 7/8 |
| t3code-server | — | -1.42% | +5.80% | +6.50% | 8/8 |
| playwright | — | -3.01% | +1.80% | +2.26% | 6/8 |
| opencode-core | — | -0.67% | +8.48% | +7.62% | 8/8 |

The four repeats still showed higher median elapsed time. Relative to the
original, the differences were +10.89% on Supabase Studio, +5.80% on
t3code-server, +1.80% on Playwright and +8.48% on OpenCode Core.
All 136 runs, including warmups, matched the baseline diagnostics and
exit codes. Peak RSS remained lower on each project.

### Typed optional AST fields and single-allocation types

Version 74 removes the two directions of the rare-field projection.
The old getter first recovered a node header from a payload address, then
used a header bit and a byte offset to reach a conditional trailing field.
The public fields of `NewExpression` even allowed a caller to build the
payload without any enclosing allocation. Its type arguments are now a
private field read directly. A compile check rejects the old standalone
literal. The factory continues to accept the same arguments.

The [frontend study](mem-frontend.md) found that reserving all of these
fields on every node increased memory use. The new layout takes advantage
of padding in the current compressed representation. A single optional
field stays inline. A call, parameter or binding element has a typed
optional handle to a record of two or three fields. The factory creates
that record only if needed, with the same scratch destination as the node.
It runs the creation hook once and counts only the node. An integration
case checks that no additional space is charged to the outer arena when
the ordinary allocation target has escaped scratch storage.

The table shows the bytes occupied by the node and its main payload on
the 64-bit compressed build. It excludes the optional records in both
versions. In version 74, those cost eight bytes for calls and parameters,
and 16 for binding elements, including alignment. Pointer widths and
alignment differ on other targets.

| Payload | Version 73 | Version 74 |
| --- | ---: | ---: |
| CallExpression | 40 B | 40 B |
| PropertyAccessExpression | 40 B | 40 B |
| ElementAccessExpression | 40 B | 40 B |
| ParameterDeclaration | 48 B | 48 B |
| BindingElement | 40 B | 48 B |
| PropertySignatureDeclaration | 48 B | 48 B |
| VariableDeclaration | 48 B | 48 B |
| ImportSpecifier | 40 B | 48 B |
| ImportDeclaration | 48 B | 48 B |
| NewExpression | 32 B | 40 B |

The generated module forbids unsafe code. Names, modifiers and the ten
base accessors use typed matches instead of loading fields through
offset tables. The remaining projection in `Node::payload` checks the
variant in release builds too. It still uses exposed provenance to reach
the data in the same allocation. The source inventory excludes generated
files, so removing the 13 generated unsafe blocks does not change that
count. Removing the two handwritten rare-field projections brings the
inventory to 171 sites and lifetime escapes.

The binder consumes unused declaration slots in blocks of eight. Each
slot is a write-once cell exactly the size of one node handle. Only the
initialized value is shared. The public `alloc_uninit_slice` function
is gone. Core string and slice copying return shared borrows. Their
public wrappers still return static borrows into reclaimable storage.

A checker created under nested scratch scopes can allocate into the
immediate parent or the root. Both regions and any reachable active
diagnostic destination are now retained once. Two integration cases
release the owning scopes out of order, check weak owners, and ensure
an unrelated diagnostic route is released.

A single allocation now holds each semantic header and its typed
payload. A private `OnceCell<Type>` supplies the header after the
payload has its final address. Layout assertions check that the payload
starts immediately after the header. The compiler checks the typed
handle and the arena drops the complete block. The construction cell
never reaches a reader. This removes the second arena allocation of
version 73 and keeps the same record sizes.

Type-list access matches the variant directly. Template literal and
union records place the type list at the same offset. The checker skips
an allocation when resolving a type to an entirely empty member set
for the first time. It still marks the type resolved and resets the
weak-type memo. Existing storage and explicitly present empty symbol
tables follow the full update path. Symbol cache lookup checks ordinary
flags before loading additional flags.

**Remaining safety boundary.** A copied `P<T>` can still outlive the
last region owner. The parser still rewinds speculative allocations
under a caller contract. The AST and symbol headers still use adjacent
data, and arena-backed static strings and slices can escape. These
changes do not establish safe graph reclamation.

#### Verification of version 74

The separately verified TypeScript checkout still matched
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. The AST file matched a new
generation and formatting pass. The dev CLI and test runner used the
same pin. Formatting, the source checks and Clippy with warnings denied
passed in the default and all-feature configurations.

| Check | Result |
| --- | --- |
| Compiler and conformance | 15,854 variants, three known invalid UTF-8 baseline differences, no unexpected differences |
| Fourslash | 4,243 passed and 408 skipped |
| Default and fast regressions | 260 passed |
| Rust integration | 1,160 passed and seven ignored across 16 binaries |
| CLI integration | 168 passed |
| Plain pointers and shared graph | 379 and 389 passed, plus both focused combined-mode cases |
| Poisoned arena | 106 compiler and parser cases passed |
| Recursion shadow and poisoned mapper runs | 172 and 158 variants without unexpected differences |
| Compile checks | Two positive examples compiled and 25 invalid examples were rejected |
| 32-bit WASI | Compiler checked, 17 AST and nine checker cases passed |

Six compiler variants timed out under the initial 20-second limit with
five workers while building other targets. The full run above used four
workers and a 150-second timeout. A native symbol case intentionally
catches a panic. WASI aborts on that panic, so the WASI count excludes
that case. The native run includes it.

On plain pointers Miri passed 34 enabled arena cases, 14 focused checker
cases, two typed payload cases with strict provenance, and the new scratch
AST case. The latter still depends on exposed provenance. An independent
negative control failed with the expected protected-borrow diagnostic.
Thread arenas were allowed to leak, and Miri did not exercise compressed
pointers.

#### Version 74 compared with version 73

The five-project screen compares versions 73 and 74 under the same
release settings with four measured pairs at one checker and eight
at the default count. The median changes were +0.81%
for instructions, 0.00% for peak RSS and
+0.26% for elapsed time. The screen measures the
combined changes to the AST, binder, arena and checker.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| webpack | 9.26 → 9.44 (+1.95%) | 428.6 → 424.5 (-0.97%) | 148.4 → 158.2 (+6.58%) | Match |
| supabase-studio | 40.80 → 41.10 (+0.72%) | 1402.6 → 1402.8 (+0.02%) | 828.5 → 831.7 (+0.38%) | Match |
| mikro-orm | 37.77 → 38.07 (+0.81%) | 1415.1 → 1419.4 (+0.31%) | 628.0 → 625.0 (-0.48%) | Match |
| drizzle-orm | 1.46 → 1.48 (+0.91%) | 90.8 → 90.8 (0.00%) | 45.6 → 45.4 (-0.41%) | Match |
| opencode-core | 22.16 → 22.31 (+0.67%) | 1581.8 → 1570.9 (-0.69%) | 855.9 → 858.1 (+0.26%) | Match |

### Version 74 catalog results

The [method](#method) uses matched release builds on an Apple M3 Max.
The comparison against `9cb24ea7c20d` ran after all test and build jobs
finished. For each project and checker count it warmed up both binaries,
then alternated their order. Four measured pairs used one checker for
retired instructions. Ten measured pairs used the default checker count
for peak RSS and elapsed time. Each percentage compares the medians of
the two binaries. The catalog summary is the median across projects.
Exit status and ordered diagnostics matched in both modes. The full output hashes matched as well.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.04 → 72.92 (+4.11%) | 1882.1 → 1843.4 (-2.06%) | 879.6 → 937.2 (+6.55%) | Match |
| xstate-main | 5.28 → 5.42 (+2.67%) | 223.3 → 215.2 (-3.65%) | 116.7 → 121.1 (+3.70%) | Match |
| webpack | 9.08 → 9.44 (+3.96%) | 441.8 → 426.3 (-3.51%) | 139.8 → 147.3 (+5.32%) | Match |
| mui-docs | 32.80 → 34.04 (+3.78%) | 1421.1 → 1395.5 (-1.80%) | 1025.8 → 1097.0 (+6.94%) | Match |
| Compiler | 1.47 → 1.50 (+2.05%) | 73.6 → 73.9 (+0.40%) | 59.0 → 61.8 (+4.74%) | Match |
| Compiler-Unions | 2.51 → 2.49 (-0.59%) | 78.7 → 78.6 (-0.13%) | 88.1 → 91.0 (+3.23%) | Match |
| cal-diy | 26.98 → 27.70 (+2.70%) | 1545.3 → 1521.8 (-1.52%) | 619.3 → 654.9 (+5.75%) | Match |
| formbricks-web | 36.39 → 37.05 (+1.80%) | 1712.3 → 1683.5 (-1.68%) | 700.3 → 742.9 (+6.08%) | Match |
| supabase-studio | 40.04 → 40.98 (+2.36%) | 1423.9 → 1399.6 (-1.71%) | 755.5 → 824.2 (+9.10%) | Match |
| t3code-server | 30.08 → 30.92 (+2.78%) | 1412.4 → 1390.6 (-1.54%) | 604.3 → 653.6 (+8.15%) | Match |
| mikro-orm | 36.93 → 38.06 (+3.05%) | 1444.3 → 1424.4 (-1.38%) | 561.5 → 622.7 (+10.90%) | Match |
| next-packages-next | 15.07 → 15.52 (+3.01%) | 578.2 → 558.4 (-3.43%) | 229.4 → 240.9 (+5.03%) | Match |
| next-root | 16.45 → 16.84 (+2.36%) | 437.1 → 417.3 (-4.54%) | 389.9 → 397.5 (+1.95%) | Match |
| storybook | 8.48 → 8.67 (+2.30%) | 425.1 → 407.9 (-4.05%) | 170.8 → 177.1 (+3.73%) | Match |
| nuxt | 8.64 → 8.79 (+1.78%) | 427.8 → 406.8 (-4.90%) | 190.2 → 195.6 (+2.84%) | Match |
| playwright | 6.43 → 6.63 (+3.05%) | 408.3 → 396.4 (-2.91%) | 127.0 → 133.7 (+5.26%) | Match |
| drizzle-orm | 1.47 → 1.47 (+0.07%) | 93.1 → 90.8 (-2.44%) | 45.9 → 45.9 (-0.01%) | Match |
| typeorm | 6.69 → 6.85 (+2.38%) | 226.5 → 226.7 (+0.08%) | 174.1 → 171.1 (-1.72%) | Match |
| date-fns | 2.85 → 2.57 (-9.76%) | 133.3 → 131.8 (-1.14%) | 136.4 → 116.2 (-14.86%) | Match |
| opencode-core | 21.67 → 22.28 (+2.82%) | 1598.1 → 1570.6 (-1.72%) | 787.0 → 874.6 (+11.14%) | Match |
| lobehub | 154.59 → 158.63 (+2.62%) | 5740.6 → 5680.3 (-1.05%) | 3782.7 → 4197.1 (+10.95%) | Match |
| sentry | 72.61 → 75.42 (+3.88%) | 1916.8 → 1885.0 (-1.66%) | 1133.2 → 1163.0 (+2.63%) | Match |

The median elapsed change across projects was +5.14%. It was
+5.69% after combining each adjacent pair of opposite run orders
with the geometric mean of their ratios and taking medians. The time
measurements include startup and can vary with other activity on the host.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | +4.11% | -2.06% | +6.55% | +6.51% | 4/5 |
| xstate-main | +2.67% | -3.65% | +3.70% | +3.53% | 5/5 |
| webpack | +3.96% | -3.51% | +5.32% | +6.20% | 5/5 |
| mui-docs | +3.78% | -1.80% | +6.94% | +8.07% | 5/5 |
| Compiler | +2.05% | +0.40% | +4.74% | +5.00% | 4/5 |
| Compiler-Unions | -0.59% | -0.13% | +3.23% | +3.40% | 5/5 |
| cal-diy | +2.70% | -1.52% | +5.75% | +7.30% | 5/5 |
| formbricks-web | +1.80% | -1.68% | +6.08% | +6.23% | 5/5 |
| supabase-studio | +2.36% | -1.71% | +9.10% | +7.57% | 5/5 |
| t3code-server | +2.78% | -1.54% | +8.15% | +8.48% | 5/5 |
| mikro-orm | +3.05% | -1.38% | +10.90% | +9.86% | 5/5 |
| next-packages-next | +3.01% | -3.43% | +5.03% | +5.19% | 4/5 |
| next-root | +2.36% | -4.54% | +1.95% | +1.73% | 4/5 |
| storybook | +2.30% | -4.05% | +3.73% | +3.20% | 4/5 |
| nuxt | +1.78% | -4.90% | +2.84% | +3.40% | 4/5 |
| playwright | +3.05% | -2.91% | +5.26% | +7.60% | 5/5 |
| drizzle-orm | +0.07% | -2.44% | -0.01% | -0.51% | 2/5 |
| typeorm | +2.38% | +0.08% | -1.72% | +1.63% | 4/5 |
| date-fns | -9.76% | -1.14% | -14.86% | -14.61% | 0/5 |
| opencode-core | +2.82% | -1.72% | +11.14% | +12.40% | 5/5 |
| lobehub | +2.62% | -1.05% | +10.95% | +10.68% | 5/5 |
| sentry | +3.88% | -1.66% | +2.63% | +3.65% | 5/5 |

The synthetic diagnostic build ran ten measured pairs per mode. Both
binaries reported the same 40 TS2322 errors in each run.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| diagnostics | 1.37 → 1.36 (-0.69%) | 104.8 → 65.2 (-37.84%) | 33.8 → 33.8 (-0.01%) | Match |

#### Repeating the largest increases in version 74

The four largest elapsed increases and all measured peak memory increases ran again with a fresh warmup and 16 pairs at default parallelism. The repeats use the same build and report only the repeated projects.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compiler | — | +0.33% | +3.62% | +4.83% | 6/8 |
| supabase-studio | — | -1.35% | +13.96% | +13.71% | 8/8 |
| mikro-orm | — | -0.73% | +7.44% | +7.90% | 8/8 |
| typeorm | — | -0.16% | +1.76% | +1.70% | 8/8 |
| opencode-core | — | -1.79% | +7.02% | +5.95% | 8/8 |
| lobehub | — | -0.82% | +6.27% | +6.47% | 8/8 |

The repeated medians showed higher elapsed time for
6 of the 6 projects
and higher peak RSS for 1. The exit codes and
ordered diagnostics matched throughout the repeated runs.

### Checked field offsets and mapper reuse

Version 74's direct comparison increased retired instructions on every
project in its five-project screen. Inspection of the arm64 release
binary showed out-of-line jump tables for name, modifier, flow and
declaration access. The same binary called a cold initializer for fresh
semantic headers. Recycling a temporary mapper performed a dynamic
type check in each direction.

Version 75 derives each field offset, the corresponding payload tag and
the expected field type from one macro invocation. A compile-time check
requires the raw pointer type of the actual field to match the requested
type exactly. The offset must be nonzero, aligned and representable in
16 bits. Required and optional node names use separate tables. A zero
entry denotes an absent field. The four separately emitted AST accessor
symbols seen in version 74 are absent from the version 75 release binary.

Only the projection module can create the value that pairs a node borrow
with the offset and field type. There is one projecting operation for
both whole payloads and individual fields. It gets the source node and
offset from the same value. Whole payloads still check the tag in release
builds. The generated module continues to forbid unsafe code. It seals
the payload trait and derives the tag from the type name. Unit payloads
now use the same constructor as other nodes, so the factory cannot pass
an arbitrary tag to a header-only allocator.

Both the declaration slots and the header cells are freshly allocated.
They are initialized directly before returning the immutable borrow.
The binder and checker reject any attempt to initialize the same slot
twice. Value symbol checks also read the symbol flags once per decision.

The mapper and inference caches remember the typed bin only for the
active permanent thread arena. They compare that arena with the current
allocation target before using the cached reference. The tokens remain
in their original bin when a worker gives up its arena. The next worker
can reclaim the same bin. Reclaimable regions always use the lookup on
the active region. The token must still belong to that arena. Transfers
advance the checkpoint epoch. Poison and shared-object audit modes
continue to disable reuse.

Two more integration cases exercise switching between a permanent
thread arena and a region, invalidating a checkpoint, and handing a
spare arena to another thread. The shared-object audit case also
checks cached access.

A separate copy of the AST crate compiled without changes. Four more
compilations each invalidated one assumption. Rust rejected a new
payload claiming an existing tag, construction of a projection with an
arbitrary offset, use of the retired header-only constructor, and a
field whose actual type disagreed with its table.

#### Inference mapper lifetime

An inference context can first be queried from inside a temporary
allocation scope. Both lazy mapper accessors used to cache a handle into
that scope even when the context lived longer. The regression check
failed at the allocator identity assertion before the temporary storage
was released. It did not need to read a dangling handle.

On a cache miss the context now routes the allocation of the mapper or
auxiliary record to its own active arena or a permanent thread arena.
When the current region belongs to a different object, the code checks
the regions already entered by this thread. This finds enclosing owners
even for unregistered scratch and loader regions. It avoids locking a
region held by a different worker. The fallback to permanent storage can
retain records past the end of the request if their owner is inactive.

The integration check exercises both kinds of mapper, a thread owner,
an unregistered outer owner and an object local to the scratch region.
It also passes Miri with strict provenance and is in the Miri workflow.
This protects the new records only. Other objects reachable through the
context still need independent owners.

#### Verification of version 75

The separate checkout of TypeScript matched the workspace pin
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. The AST matched fresh
generation. The checked field tables preserve the 251 mappings across
12 accessors from version 74. The ten sampled AST allocations and the
24-byte compressed semantic header kept their sizes. Formatting, source
lint and Clippy with warnings denied passed. Clippy covered all targets
with default features and with all features enabled.

| Check | Result |
| --- | --- |
| Compiler and conformance | 15,854 variants, three known invalid UTF-8 baseline differences, no unexpected differences |
| Fourslash | 4,243 passed and 408 skipped |
| Default and fast regressions | 260 passed |
| Compile checks including the AST field probes | Three valid examples compiled and 29 invalid examples were rejected |
| Rust integration | 1,163 passed and seven ignored across 16 binaries |
| CLI integration | 168 passed |
| Plain pointers and shared graph | 382 and 392 passed, plus both combined-mode cases |
| Poisoned arena | 106 compiler and parser cases passed |
| Recursion shadow and poisoned mapper runs | 172 and 158 variants without unexpected differences |
| 32-bit WASI | Compiler checked, 17 AST and ten checker cases passed |

WASI excludes the same native panic-catching case as version 74. Miri
with plain pointers passed 35 enabled arena checks, 15 selected checker
checks and the AST scratch case. The AST still depends on exposed
provenance. Two typed payload cases and the mapper lifetime case also
passed with strict provenance. The separate negative control failed as
expected when rewinding storage under a protected reference.

These checks leave the [graph lifetime problem](#what-still-prevents-safe-region-reclamation)
open. The handle does not retain the region, and the compiler cannot
prevent the last owner being dropped while a handle or a borrowed
reference is still in use. The AST and symbols still rely on adjacent
payloads. Parser rollback and arena-backed static views require
separate lifetime guarantees.

#### Version 75 compared with version 73

The five-project screen compares versions 73 and 75 under the same
release settings with four measured pairs at one checker and eight
at the default count. The median changes were −0.12%
for instructions, −0.06% for peak RSS and
+0.68% for elapsed time. The screen measures the
combined changes to the AST, binder, arena and checker.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| webpack | 9.27 → 9.29 (+0.26%) | 429.3 → 427.0 (-0.52%) | 155.2 → 169.5 (+9.22%) | Match |
| supabase-studio | 40.50 → 40.39 (-0.28%) | 1399.5 → 1398.8 (-0.05%) | 840.3 → 832.7 (-0.89%) | Match |
| mikro-orm | 37.75 → 37.51 (-0.63%) | 1428.8 → 1426.0 (-0.20%) | 620.1 → 609.8 (-1.67%) | Match |
| drizzle-orm | 1.46 → 1.46 (-0.12%) | 90.7 → 90.8 (+0.11%) | 45.8 → 46.1 (+0.68%) | Match |
| opencode-core | 22.13 → 22.11 (-0.10%) | 1586.0 → 1585.1 (-0.06%) | 841.8 → 863.1 (+2.52%) | Match |

Webpack's initial elapsed time increased 9.22%. A repeat on the same
five projects used a fresh warmup and 16 pairs with the default number
of checkers. The median changes against version 73 on the repeat were
−0.46% for peak RSS and −0.63%
for elapsed time. The full catalog below uses the original compiler as
the baseline.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | — | -0.60% | -0.68% | -1.61% | 3/8 |
| supabase-studio | — | -0.02% | +0.73% | -0.64% | 3/8 |
| mikro-orm | — | -0.54% | -2.18% | -1.31% | 1/8 |
| drizzle-orm | — | +0.16% | -0.50% | -0.17% | 4/8 |
| opencode-core | — | -0.46% | -0.63% | -1.24% | 2/8 |

### Version 75 catalog results

The [method](#method) uses matched release builds on an Apple M3 Max.
The comparison against `9cb24ea7c20d` ran after all test and build jobs
finished. For each project and checker count it warmed up both binaries,
then alternated their order. Four measured pairs used one checker for
retired instructions. Ten measured pairs used the default checker count
for peak RSS and elapsed time. Each percentage compares the medians of
the two binaries. The catalog summary is the median across projects.
Exit status and ordered diagnostics matched in both modes. The full output hashes matched as well.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.04 → 71.04 (+1.43%) | 1881.5 → 1846.9 (-1.84%) | 848.4 → 893.8 (+5.34%) | Match |
| xstate-main | 5.28 → 5.36 (+1.44%) | 223.8 → 214.4 (-4.19%) | 116.1 → 120.6 (+3.92%) | Match |
| webpack | 9.08 → 9.28 (+2.27%) | 441.7 → 426.7 (-3.40%) | 140.3 → 149.0 (+6.19%) | Match |
| mui-docs | 32.78 → 33.78 (+3.05%) | 1421.1 → 1394.6 (-1.87%) | 1040.6 → 1061.2 (+1.99%) | Match |
| Compiler | 1.47 → 1.47 (+0.48%) | 73.7 → 73.8 (+0.16%) | 62.0 → 63.5 (+2.41%) | Match |
| Compiler-Unions | 2.51 → 2.47 (-1.47%) | 78.6 → 78.5 (-0.09%) | 90.5 → 92.1 (+1.79%) | Match |
| cal-diy | 26.97 → 27.37 (+1.46%) | 1535.9 → 1518.0 (-1.17%) | 625.1 → 660.2 (+5.62%) | Match |
| formbricks-web | 35.65 → 36.12 (+1.31%) | 1711.0 → 1685.5 (-1.49%) | 700.7 → 737.5 (+5.26%) | Match |
| supabase-studio | 39.51 → 40.35 (+2.13%) | 1424.0 → 1401.8 (-1.55%) | 739.8 → 822.7 (+11.21%) | Match |
| t3code-server | 30.04 → 30.56 (+1.71%) | 1415.3 → 1391.0 (-1.72%) | 606.2 → 655.9 (+8.19%) | Match |
| mikro-orm | 36.75 → 37.51 (+2.09%) | 1425.5 → 1420.2 (-0.37%) | 562.5 → 616.0 (+9.51%) | Match |
| next-packages-next | 15.06 → 15.28 (+1.46%) | 577.9 → 559.7 (-3.15%) | 231.7 → 241.0 (+4.00%) | Match |
| next-root | 16.46 → 16.64 (+1.09%) | 437.7 → 417.5 (-4.61%) | 389.7 → 397.8 (+2.08%) | Match |
| storybook | 8.47 → 8.57 (+1.20%) | 425.6 → 409.8 (-3.71%) | 168.1 → 174.5 (+3.82%) | Match |
| nuxt | 8.64 → 8.70 (+0.68%) | 425.4 → 407.9 (-4.13%) | 183.0 → 192.5 (+5.21%) | Match |
| playwright | 6.43 → 6.53 (+1.49%) | 405.7 → 391.0 (-3.62%) | 122.5 → 125.5 (+2.45%) | Match |
| drizzle-orm | 1.47 → 1.46 (-0.89%) | 93.1 → 90.8 (-2.42%) | 44.7 → 44.5 (-0.51%) | Match |
| typeorm | 6.70 → 6.77 (+1.03%) | 226.1 → 226.3 (+0.08%) | 168.1 → 173.6 (+3.27%) | Match |
| date-fns | 2.85 → 2.56 (-10.40%) | 133.1 → 131.8 (-0.99%) | 137.1 → 117.6 (-14.21%) | Match |
| opencode-core | 21.66 → 22.11 (+2.09%) | 1600.6 → 1580.7 (-1.24%) | 784.7 → 884.1 (+12.67%) | Match |
| lobehub | 153.20 → 156.01 (+1.84%) | 5714.2 → 5685.1 (-0.51%) | 3836.6 → 4048.3 (+5.52%) | Match |
| sentry | 73.20 → 75.12 (+2.63%) | 1910.4 → 1879.5 (-1.62%) | 1107.9 → 1165.0 (+5.15%) | Match |

The median elapsed change across projects was +4.57%. It was
+4.43% after combining each adjacent pair of opposite run orders
with the geometric mean of their ratios and taking medians. The time
measurements include startup and can vary with other activity on the host.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | +1.43% | -1.84% | +5.34% | +5.33% | 5/5 |
| xstate-main | +1.44% | -4.19% | +3.92% | +3.04% | 5/5 |
| webpack | +2.27% | -3.40% | +6.19% | +5.45% | 5/5 |
| mui-docs | +3.05% | -1.87% | +1.99% | +3.07% | 4/5 |
| Compiler | +0.48% | +0.16% | +2.41% | +1.68% | 4/5 |
| Compiler-Unions | -1.47% | -0.09% | +1.79% | -0.11% | 2/5 |
| cal-diy | +1.46% | -1.17% | +5.62% | +5.80% | 4/5 |
| formbricks-web | +1.31% | -1.49% | +5.26% | +5.04% | 5/5 |
| supabase-studio | +2.13% | -1.55% | +11.21% | +10.93% | 5/5 |
| t3code-server | +1.71% | -1.72% | +8.19% | +8.62% | 4/5 |
| mikro-orm | +2.09% | -0.37% | +9.51% | +8.61% | 5/5 |
| next-packages-next | +1.46% | -3.15% | +4.00% | +5.01% | 5/5 |
| next-root | +1.09% | -4.61% | +2.08% | +0.96% | 5/5 |
| storybook | +1.20% | -3.71% | +3.82% | +3.05% | 4/5 |
| nuxt | +0.68% | -4.13% | +5.21% | +3.85% | 5/5 |
| playwright | +1.49% | -3.62% | +2.45% | +1.30% | 5/5 |
| drizzle-orm | -0.89% | -2.42% | -0.51% | +0.16% | 4/5 |
| typeorm | +1.03% | +0.08% | +3.27% | +1.80% | 3/5 |
| date-fns | -10.40% | -0.99% | -14.21% | -13.33% | 0/5 |
| opencode-core | +2.09% | -1.24% | +12.67% | +7.81% | 5/5 |
| lobehub | +1.84% | -0.51% | +5.52% | +6.09% | 5/5 |
| sentry | +2.63% | -1.62% | +5.15% | +5.57% | 5/5 |

The synthetic diagnostic build ran ten measured pairs per mode. Both
binaries reported the same 40 TS2322 errors in each run.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| diagnostics | 1.37 → 1.36 (-0.85%) | 103.7 → 65.5 (-36.81%) | 34.1 → 33.7 (-1.00%) | Match |

#### Repeating the largest increases in version 75

The four largest elapsed increases and all measured peak memory increases ran again with a fresh warmup and 16 pairs at default parallelism. The repeats use the same build and report only the repeated projects.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compiler | — | +0.07% | +1.38% | +2.42% | 5/8 |
| supabase-studio | — | -1.68% | +9.29% | +11.28% | 8/8 |
| t3code-server | — | -1.99% | +5.81% | +4.93% | 8/8 |
| mikro-orm | — | +0.47% | +6.81% | +6.06% | 8/8 |
| typeorm | — | -0.11% | +2.13% | +2.46% | 8/8 |
| opencode-core | — | -1.54% | +8.33% | +8.30% | 8/8 |

All six repeats were slower. Supabase Studio, t3code-server, MikroORM,
TypeORM and opencode-core were slower in all eight pairs of opposite
orders. Compiler was slower in five of eight. Peak RSS rose on Compiler
and MikroORM. TypeORM's small initial increase reversed. Exit codes and
ordered diagnostics matched throughout the repeats.

#### Interpreting the comparison

The smaller changes against version 73 do not resolve the slowdown
against the original compiler. In the full catalog, 19 projects retired
more instructions and 20 took longer. The two elapsed improvements were
date-fns and Drizzle. The diagnostic workload saved 38.2 MiB at peak.
It amplifies one particular use of file storage and is excluded from
the catalog figures.

The compiler still needs to associate graph references with their owners
and prevent rollback from invalidating published objects. Those are
independent of the measured slowdown. Removing the checks on shared
mutation or reusing a borrowed allocation would undermine the ownership
changes. The current version does not meet either the safe reclamation
or the no-regression requirement.

### Parser scratch storage and typed node handles

Version 76 removes the arena checkpoint, pin and rewind operations. A
failed speculative parse restores the token state, diagnostics and
parser counters while its allocations remain with the file. A type
predicate lookahead delays identifier allocation until the predicate
is confirmed. This reduces the cost of retaining failed attempts.

A declaration member probe runs its own parser. It starts from the
source position and context used for lazy reading. It returns only
metadata and counters. A directive, diagnostic or other side effect
makes the file parser parse the list normally. A file can share a
temporary region across probes and releases it after a batch reaches
1,536 nodes or the parser is dropped. The initial allocation is capped
at 64 KiB. Rejected probes also consume a budget based on the length of
the file. This limits repeated work on nested failures.

The public borrowed, embedded and owned parse entry points allocate the
tree with the file descriptor outside scratch storage. The owned entry
point selects the owner before choosing where to store the source
bytes. This also covers an intervening thread arena inside a scratch
scope. The CLI still has a separate split storage path that retains text
after releasing a file's tree.

Generated visitors and cloners take an existing node handle. Callers
import `tsrs_ast::NodeHandle`. The factory allocates a typed header and
payload together and records the source file's two handles before
calling the creation hook. Flow reduction keeps the node and borrows
its payload. Borrowing an arbitrary node no longer lets a caller mint a
handle via `Node::as_p`. The internal constructor `P::from_arena` is
private. Zero-sized handle targets consume an aligned slot so they
have distinct addresses inside a chunk even at the edge of the
compressed reservation.

On a public mapped cache miss, the input producer runs before the
cache enters the entry's region. Its error can no longer refer to
storage allocated inside the failed entry. The public Rust API takes
owned `ContentMappedInputs` with text and parse options for each
virtual file. A lease exposes text, metadata, file identity and
diagnostic codes through borrowed views. It no longer accepts an
arbitrary prebuilt mapper graph or exposes raw nodes. The compiler's
internal transform and binding path keeps its source maps and
diagnostics. Ordinary and mapped cache misses inside scratch scopes
use their own root for all escaping allocations.

The ordinary `SourceFileLease::source_file` now returns
`LeasedSource<'_>`. Its checked node and symbol lookups return
`OriginalNode<'_>` and `LeasedSymbol<'_>`. The cached file owns the
wire order and lazy reverse index. The encoder assigns the file ID
after visiting the tree. Printing borrows original nodes from a fixed
set of leases. A file-owned symbol query serializes declaration
handles and related symbols inside the lease. Only owned wire values
leave. Program lookups keep using the snapshot scope and session
index. Custom Rust checker hosts use `CachedFileScope::custom` for
their own graph and cleanup callback. Real cache leases no longer
expose a raw file field or an independently removable callback.

The checker avoids a repeated member lookup after a definite miss,
reuses the first alias after dropping the iterator and checks index
information before borrowing a member table on the contextual path.
The lazy lookup still retries after resolution.

#### Remaining ownership limits

Releasing a whole region can still invalidate a copied `P<T>` or an
arena slice. Neither the handle nor an address lookup can keep the
owner alive across a dereference. The program and checker graphs, the
internal mapper callback and the split CLI path still rely
on the caller retaining the correct owner. Two handwritten AST
projections still rely on the provenance of the enclosing allocation.
Removing rewind and rejecting specific escaping borrows does not
establish safe reclamation for the compiler graph.

#### Verification of version 76

The isolated checkout used the workspace's pinned reference,
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. Fresh AST generation
matched the checked-in bytes. Formatting, whitespace, source checks
and strict Clippy passed in both the default and all-feature builds.
The ten sampled node layouts were unchanged. The checker type header
still occupied 24 bytes in the compressed build.

The compiler and conformance run covered all 15,854 variants and all
baseline kinds. The only known differences were the three invalid
UTF-8 comparisons for `regexInvalidUtf8WithUnicodeFlag`. The 172
shadow cases, 158 mapper cases with poisoned storage, 158 fast cases,
4,243 fourslash cases and 260 regression runs passed. Fourslash
skipped 408 cases.

The main integration suites passed 1,170 cases with six ignored.
All 168 CLI cases passed. A separate run used a fresh build of the
pinned JavaScript SDK to exercise the ignored client interoperability
case. The leased encoding matched all 12 Go fixtures with the session
file ID set. A live session returned the same symbol metadata, parent,
declaration order and encoded bytes across repeated cache lookups.
The region expiration test resolves the declaration index from the
tree because a list entry can occupy a wire position.

Poison runs passed 108 compiler and parser cases and 13 focused
API, codec and project cases. Plain pointers passed 381 cases, the
shared graph passed 391, and the combined configuration passed two
focused cases. The compiler checked for WASI and 18 AST and ten
checker cases ran there.

Miri passed 34 arena cases with four ignored, two AST cases, three
parser cases, one leased index case and 15 checker cases. Three
checker cases also ran with strict provenance. These runs used plain
pointers and disabled leak reporting. The AST, parser and leased index
runs still warned about integer-to-pointer conversion. Miri does not
model the compressed address reservation.

The compiler accepted four valid API examples and rejected 44
misuses. These included retaining file text, diagnostics, nodes,
symbols or member names beyond a lease and releasing a lease while
a borrowed node was live. The AST crate also built unmodified and
rejected four deliberate violations of the payload and projection
invariants.

### Version 76 catalog results

I measured three matched release builds on the Apple M3 Max. Every
project uses one warmup per binary and checker count. Three measured
rotations use one checker for instructions. Six rotations, covering
each of the six possible orders once, use the default checker count for
peak RSS and wall time. Runs use the public catalog's fast mode,
`/usr/bin/time -l` counters and a monotonic clock around the full
process. All three binaries had the same compiler fingerprint, release
profile, features and Rust flags, with debug information enabled and
stripping disabled. Exit status, ordered diagnostics and full output
hashes matched in both modes on all 22 projects.

Each cell lists medians for the original compiler (`9cb24ea7c20d`),
version 75 (`71c1e79ac`) and version 76. The percentages compare
version 76 with the original and version 75 respectively. They use
unrounded values. Catalog summaries take the median of the 22
per-project changes.

Compared with the original, instructions rose 2.75%, peak RSS fell
0.53% and elapsed time rose 4.55%. The respective counts of projects
with lower values were two, twelve and three. Compared with version
75 the medians rose 1.05%, 1.60% and 0.17%. Peak RSS increased on
20 projects. Drizzle ORM used 14.02% more memory than version 75
and date-fns used 12.63% more. These increases motivated a change to
temporary storage in the next experiment.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| formbricks-web | 35.62 / 36.11 / 36.66 (+2.93% / +1.52%) | 1709.7 / 1683.5 / 1701.7 (-0.47% / +1.08%) | 865.9 / 918.4 / 928.4 (+7.22% / +1.09%) |
| supabase-studio | 39.55 / 40.38 / 40.76 (+3.06% / +0.93%) | 1424.2 / 1396.8 / 1413.7 (-0.74% / +1.21%) | 914.8 / 984.2 / 982.7 (+7.42% / -0.15%) |
| webpack | 9.08 / 9.28 / 9.23 (+1.67% / -0.59%) | 436.6 / 430.5 / 429.3 (-1.68% / -0.27%) | 154.8 / 167.8 / 167.2 (+7.97% / -0.40%) |
| Compiler | 1.47 / 1.47 / 1.47 (+0.34% / -0.13%) | 73.7 / 73.6 / 75.8 (+2.92% / +2.95%) | 64.5 / 61.6 / 62.9 (-2.47% / +2.07%) |
| drizzle-orm | 1.48 / 1.47 / 1.54 (+3.96% / +5.09%) | 93.1 / 90.9 / 103.6 (+11.29% / +14.02%) | 46.6 / 46.6 / 45.5 (-2.31% / -2.42%) |
| vscode | 70.05 / 71.04 / 71.02 (+1.39% / -0.04%) | 1881.8 / 1844.8 / 1853.8 (-1.49% / +0.49%) | 1024.0 / 1051.0 / 1068.8 (+4.37% / +1.69%) |
| xstate-main | 5.28 / 5.36 / 5.44 (+2.97% / +1.52%) | 222.2 / 214.3 / 228.9 (+3.04% / +6.84%) | 117.7 / 122.1 / 122.2 (+3.84% / +0.09%) |
| mui-docs | 32.78 / 33.77 / 34.17 (+4.24% / +1.17%) | 1423.3 / 1399.5 / 1411.2 (-0.85% / +0.83%) | 1038.5 / 1102.0 / 1111.0 (+6.98% / +0.81%) |
| Compiler-Unions | 2.51 / 2.47 / 2.48 (-1.22% / +0.33%) | 78.7 / 78.5 / 80.5 (+2.26% / +2.56%) | 91.4 / 92.4 / 93.0 (+1.75% / +0.70%) |
| cal-diy | 26.99 / 27.39 / 27.72 (+2.70% / +1.21%) | 1555.7 / 1506.6 / 1530.0 (-1.66% / +1.55%) | 643.7 / 682.5 / 673.5 (+4.63% / -1.31%) |
| t3code-server | 30.05 / 30.56 / 31.08 (+3.45% / +1.71%) | 1421.7 / 1390.5 / 1413.5 (-0.58% / +1.65%) | 620.7 / 668.8 / 672.0 (+8.26% / +0.48%) |
| mikro-orm | 36.75 / 37.51 / 37.63 (+2.39% / +0.31%) | 1438.1 / 1434.1 / 1444.4 (+0.44% / +0.71%) | 568.0 / 625.6 / 632.6 (+11.37% / +1.13%) |
| next-packages-next | 15.07 / 15.29 / 15.25 (+1.16% / -0.30%) | 576.2 / 560.3 / 557.5 (-3.25% / -0.50%) | 234.5 / 247.3 / 244.9 (+4.44% / -0.96%) |
| next-root | 16.48 / 17.55 / 16.62 (+0.85% / -5.32%) | 436.7 / 416.5 / 418.2 (-4.25% / +0.41%) | 481.6 / 433.6 / 517.4 (+7.43% / +19.34%) |
| storybook | 8.48 / 8.58 / 9.15 (+7.93% / +6.63%) | 423.9 / 410.1 / 447.6 (+5.59% / +9.15%) | 167.6 / 175.7 / 175.1 (+4.46% / -0.34%) |
| nuxt | 8.65 / 8.71 / 8.92 (+3.20% / +2.47%) | 426.1 / 408.3 / 419.2 (-1.63% / +2.67%) | 186.3 / 194.8 / 189.3 (+1.61% / -2.83%) |
| playwright | 6.43 / 6.53 / 6.62 (+2.91% / +1.42%) | 405.4 / 397.0 / 409.3 (+0.94% / +3.10%) | 124.9 / 129.4 / 129.0 (+3.28% / -0.33%) |
| typeorm | 6.70 / 6.77 / 6.79 (+1.29% / +0.23%) | 225.8 / 226.7 / 232.9 (+3.10% / +2.72%) | 174.6 / 179.2 / 179.6 (+2.89% / +0.26%) |
| date-fns | 2.86 / 2.60 / 2.76 (-3.68% / +5.83%) | 133.4 / 131.7 / 148.3 (+11.21% / +12.63%) | 139.9 / 121.2 / 129.3 (-7.59% / +6.70%) |
| opencode-core | 21.64 / 22.13 / 22.22 (+2.66% / +0.39%) | 1601.9 / 1575.5 / 1592.4 (-0.59% / +1.08%) | 837.8 / 912.6 / 886.9 (+5.86% / -2.82%) |
| lobehub | 153.29 / 156.06 / 157.89 (+3.00% / +1.17%) | 5726.3 / 5669.6 / 5783.4 (+1.00% / +2.01%) | 3912.0 / 4101.7 / 4215.1 (+7.75% / +2.76%) |
| sentry | 72.62 / 74.56 / 74.66 (+2.81% / +0.13%) | 1913.0 / 1885.3 / 1901.6 (-0.60% / +0.86%) | 1109.7 / 1186.1 / 1166.1 (+5.08% / -1.68%) |

The separate build with 40 TS2322 diagnostics used six measured
rotations in each mode. It is excluded from the catalog.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| diagnostics | 1.37 / 1.36 / 1.36 (-0.58% / +0.18%) | 105.2 / 66.0 / 69.6 (-33.87% / +5.32%) | 33.6 / 33.0 / 34.1 (+1.44% / +3.27%) |

### Reusing complete slabs for temporary parser work

Version 77 changes how the parser discards temporary results. A
standard 1 MiB slab can contain many independent short-lived regions.
As long as one allocation or the thread's current slab keeps it
alive, dropping a single region leaves its pages resident. The new
declaration probes introduced a stream of these short-lived regions
in the fast parser. The [emit measurements](mem-emit-regions.md)
predate that workload.

In a compressed build each probe batch now requests a whole slab
from the existing cache. Only the pages touched by the batch need to
be resident. The region returns the slab for reuse at the end of the
batch. Plain pointers and poisoning keep the smaller initial size.
The file and probe never share an allocation target.

The probe parser keeps a separate factory and reuses the empty list
stack within a batch. Each attempt gets a fresh scanner and parser
state. On encountering a blocker it stops before parsing the rest of
the list. Every member of an accepted list must pass the same checks
as before. No temporary outer node list needs to be materialized.
The factory counts are cumulative across attempts. The file records
only the deltas for accepted probes.

For an obvious import binding, named import or string literal, the
parser can identify a declaration without a scanner snapshot. Comments,
escapes, dynamic imports and ambiguous tokens still go through the
scanner. The checker now skips rereading an absent members table. It
can initialize a lazy slot from the symbol the immutable layout just
returned. An inherited miss still takes the retry path.

#### Verification of version 77

The standard and forced-lazy runs each covered all 15,854 compiler
and conformance variants and all six baseline kinds. The per-kind
counts were identical. Both had only the same three known invalid
UTF-8 differences. All 4,243 enabled fourslash cases, 260 regression
runs, 172 shadow cases, 158 poisoned mapper cases and 158 fast-mode
cases passed. Fourslash skipped 408 cases.

The new integration case parses 600 interfaces twice, mixing 100
eager lists with 500 deferred lists. It compares the counts and
source positions after repeated batch rotation, then forces every
lazy list. The normal suites passed 1,171 cases with six ignored.
All 168 CLI cases passed. The pinned JavaScript client check passed
separately. Poison runs passed 109 compiler and parser cases and
13 focused API, codec and project cases.

The pointer modes, WASI, compile-time misuse checks, generated AST
layouts and focused Miri runs had the same results as version 76.
The new batch case runs in a separate process and was skipped under
Miri. The two Clippy configurations, formatting, source checks and
diff checks passed. The release build excludes debug assertions. A
subsequent lint fix changed the failure message of a debug assertion
on the temporary node stack. It did not change release behavior.

### Version 77 catalog results

I rebuilt the candidate and repeated the [three-way comparison](#version-76-catalog-results).
Each cell lists the original, version 75 and version 77 in that order.
The percentages compare version 77 to the original and to version 75
respectively. Exit status, ordered diagnostics and full output hashes
matched on all 22 projects in both modes, including the warmups.
There were 726 invocations across the catalog.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +1.08% | 3/22 | −1.45% | 16/22 | +4.62% | 1/22 |
| Version 75 | −0.35% | 15/22 | +0.29% | 6/22 | +0.54% | 8/22 |

Relative to the same version 75 baseline, the median RSS increase
shrank from 1.60% to 0.29%. The increases on Drizzle ORM and
date-fns shrank from 14.02% and 12.63% to 1.37% and 1.51%.
This comparison covers both the parser and checker changes. It does
not isolate how much of the difference came from each change.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| drizzle-orm | 1.48 / 1.46 / 1.47 (-0.72% / +0.18%) | 93.0 / 90.9 / 92.1 (-0.97% / +1.37%) | 46.1 / 46.4 / 51.5 (+11.87% / +10.99%) |
| xstate-main | 5.29 / 5.36 / 5.34 (+1.07% / -0.38%) | 223.0 / 214.7 / 216.0 (-3.13% / +0.61%) | 134.1 / 146.1 / 138.8 (+3.51% / -4.97%) |
| Compiler | 1.47 / 1.47 / 1.47 (+0.07% / -0.40%) | 73.8 / 73.7 / 75.2 (+1.95% / +2.04%) | 61.2 / 62.8 / 63.6 (+3.79% / +1.17%) |
| Compiler-Unions | 2.51 / 2.47 / 2.47 (-1.58% / -0.09%) | 78.7 / 78.5 / 80.0 (+1.69% / +1.94%) | 90.1 / 94.3 / 94.0 (+4.27% / -0.36%) |
| supabase-studio | 39.76 / 40.98 / 40.19 (+1.09% / -1.91%) | 1419.9 / 1397.7 / 1401.6 (-1.29% / +0.28%) | 918.7 / 1005.5 / 988.0 (+7.55% / -1.73%) |
| formbricks-web | 35.66 / 36.15 / 36.45 (+2.20% / +0.81%) | 1712.2 / 1681.7 / 1688.3 (-1.40% / +0.40%) | 821.1 / 864.8 / 877.4 (+6.85% / +1.46%) |
| webpack | 9.09 / 9.30 / 9.22 (+1.47% / -0.81%) | 442.9 / 426.3 / 429.1 (-3.12% / +0.65%) | 153.6 / 163.1 / 163.9 (+6.74% / +0.54%) |
| vscode | 70.37 / 71.26 / 71.02 (+0.92% / -0.34%) | 1881.3 / 1841.7 / 1845.8 (-1.88% / +0.22%) | 984.3 / 1021.3 / 1026.8 (+4.32% / +0.54%) |
| mui-docs | 33.15 / 34.28 / 33.92 (+2.34% / -1.03%) | 1420.7 / 1401.0 / 1399.6 (-1.48% / -0.10%) | 1105.9 / 1131.5 / 1138.8 (+2.98% / +0.65%) |
| cal-diy | 27.17 / 27.52 / 27.54 (+1.37% / +0.06%) | 1546.5 / 1516.2 / 1519.7 (-1.73% / +0.23%) | 636.7 / 679.2 / 674.3 (+5.91% / -0.73%) |
| t3code-server | 30.13 / 30.66 / 30.93 (+2.66% / +0.88%) | 1411.6 / 1393.0 / 1396.1 (-1.10% / +0.22%) | 615.4 / 673.4 / 677.1 (+10.03% / +0.56%) |
| mikro-orm | 36.82 / 37.60 / 37.44 (+1.70% / -0.41%) | 1442.9 / 1435.1 / 1418.6 (-1.68% / -1.15%) | 569.2 / 612.0 / 615.5 (+8.14% / +0.57%) |
| next-packages-next | 15.11 / 15.34 / 15.24 (+0.85% / -0.61%) | 577.6 / 561.0 / 558.9 (-3.23% / -0.37%) | 231.8 / 248.2 / 243.2 (+4.92% / -2.03%) |
| next-root | 16.58 / 16.76 / 16.69 (+0.65% / -0.43%) | 439.5 / 418.2 / 417.4 (-5.02% / -0.18%) | 418.8 / 426.7 / 419.5 (+0.14% / -1.69%) |
| storybook | 8.49 / 8.61 / 8.75 (+3.06% / +1.71%) | 426.2 / 408.5 / 416.4 (-2.28% / +1.95%) | 174.5 / 178.0 / 176.0 (+0.91% / -1.10%) |
| nuxt | 8.67 / 8.72 / 8.72 (+0.50% / -0.08%) | 423.9 / 405.2 / 406.5 (-4.11% / +0.31%) | 190.1 / 198.6 / 198.1 (+4.19% / -0.27%) |
| playwright | 6.44 / 6.54 / 6.49 (+0.86% / -0.63%) | 407.1 / 396.4 / 395.1 (-2.96% / -0.33%) | 123.8 / 127.8 / 130.4 (+5.36% / +2.05%) |
| typeorm | 6.76 / 6.79 / 6.77 (+0.17% / -0.36%) | 226.3 / 227.2 / 227.0 (+0.31% / -0.10%) | 171.6 / 175.4 / 177.3 (+3.32% / +1.08%) |
| date-fns | 2.86 / 2.61 / 2.63 (-8.27% / +0.78%) | 132.7 / 131.7 / 133.7 (+0.78% / +1.51%) | 137.6 / 120.1 / 122.0 (-11.33% / +1.58%) |
| opencode-core | 21.75 / 22.13 / 22.09 (+1.55% / -0.15%) | 1598.8 / 1574.2 / 1603.3 (+0.28% / +1.85%) | 779.0 / 880.6 / 896.8 (+15.12% / +1.85%) |
| lobehub | 153.52 / 156.26 / 157.76 (+2.76% / +0.96%) | 5729.5 / 5679.6 / 5730.2 (+0.01% / +0.89%) | 3978.1 / 4133.4 / 4145.3 (+4.20% / +0.29%) |
| sentry | 72.85 / 74.69 / 74.03 (+1.62% / -0.89%) | 1912.3 / 1885.0 / 1885.1 (-1.42% / +0.01%) | 1116.9 / 1172.7 / 1176.3 (+5.32% / +0.31%) |

The separate 40-project diagnostic build retained the same 40 TS2322
errors on all 42 invocations. It is excluded from the catalog.

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| diagnostics | 1.37 / 1.36 / 1.36 (-1.05% / -0.22%) | 103.6 / 67.4 / 65.4 (-36.85% / -2.93%) | 34.8 / 34.9 / 34.7 (-0.37% / -0.66%) |

#### Repeating the largest increases in version 77

I selected the six largest increases in elapsed time versus the
original, the six largest increases in elapsed time and peak RSS versus
version 75, and next-root, whose elapsed time varied widely in the
previous run. The overlapping groups cover 12 projects. Each had
one new warmup and twelve measured runs per binary at the default
checker count, covering all six orders twice. The 468 invocations
matched on exit status, ordered diagnostics and full output hashes.

Against the original, the median changes on this subset were −1.53%
for peak RSS and +5.16% for elapsed time. Elapsed time rose on eleven
projects. Against version 75 they were +0.70% and −0.18%, with higher
peak RSS on ten and higher elapsed time on five. The 11.87% Drizzle
ORM slowdown in the first run fell to 0.39% on repeat. OpenCode
remained slower at +7.51%, and Supabase Studio at +9.87%. Compiler and
Compiler-Unions retained their peak memory increases.

The first table uses the same ordering as the catalog. The second
pairs each order with its reverse, takes the geometric mean of the two
elapsed time ratios in each pair and reports the median of the six
pairs. A slower block has a ratio above one. These repeats are
separate from the full catalog.

| Project | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: |
| drizzle-orm | 93.0 / 90.8 / 92.1 (-1.03% / +1.37%) | 45.1 / 45.0 / 45.3 (+0.39% / +0.69%) |
| Compiler | 73.6 / 73.8 / 75.3 (+2.38% / +2.05%) | 59.3 / 61.2 / 61.8 (+4.18% / +1.03%) |
| Compiler-Unions | 78.6 / 78.6 / 80.2 (+2.10% / +2.08%) | 89.5 / 91.7 / 91.1 (+1.75% / -0.72%) |
| supabase-studio | 1424.5 / 1400.6 / 1401.6 (-1.61% / +0.07%) | 757.1 / 835.8 / 831.9 (+9.87% / -0.46%) |
| formbricks-web | 1709.6 / 1684.7 / 1692.0 (-1.03% / +0.43%) | 732.5 / 777.0 / 776.9 (+6.06% / -0.02%) |
| t3code-server | 1419.6 / 1389.2 / 1398.1 (-1.51% / +0.64%) | 672.3 / 718.2 / 723.9 (+7.68% / +0.80%) |
| mikro-orm | 1447.4 / 1437.7 / 1423.9 (-1.62% / -0.96%) | 635.6 / 687.0 / 684.6 (+7.71% / -0.35%) |
| next-root | 437.5 / 417.8 / 419.6 (-4.09% / +0.42%) | 396.9 / 406.1 / 403.2 (+1.58% / -0.72%) |
| storybook | 422.1 / 411.6 / 414.7 (-1.73% / +0.76%) | 175.0 / 185.2 / 182.5 (+4.26% / -1.46%) |
| playwright | 407.7 / 392.7 / 395.8 (-2.92% / +0.81%) | 132.1 / 139.8 / 141.2 (+6.85% / +0.94%) |
| date-fns | 133.1 / 131.5 / 133.6 (+0.37% / +1.57%) | 143.9 / 125.1 / 121.1 (-15.84% / -3.16%) |
| opencode-core | 1597.4 / 1575.1 / 1572.8 (-1.54% / -0.14%) | 887.5 / 947.3 / 954.1 (+7.51% / +0.72%) |

| Project | Elapsed vs original | Slower blocks | Elapsed vs 75 | Slower blocks |
| --- | ---: | ---: | ---: | ---: |
| drizzle-orm | +0.79% | 4/6 | +0.79% | 4/6 |
| Compiler | +2.21% | 6/6 | +0.78% | 4/6 |
| Compiler-Unions | +2.48% | 6/6 | -0.55% | 3/6 |
| supabase-studio | +10.62% | 6/6 | +0.33% | 4/6 |
| formbricks-web | +6.18% | 6/6 | +0.69% | 4/6 |
| t3code-server | +8.28% | 6/6 | +1.08% | 4/6 |
| mikro-orm | +7.72% | 6/6 | -0.26% | 2/6 |
| next-root | +1.63% | 5/6 | -0.98% | 1/6 |
| storybook | +4.30% | 6/6 | -0.96% | 1/6 |
| playwright | +6.16% | 6/6 | +1.34% | 3/6 |
| date-fns | -14.62% | 0/6 | -1.37% | 2/6 |
| opencode-core | +7.19% | 5/6 | +0.79% | 4/6 |

#### What still blocks completion

Two additional compile-only checks returned a `P<u32>` and an
arena-backed `&'static str` from functions whose local region had
already been dropped by the time control returned. Rust accepted
both functions. Neither function was run. The owner-bound API and
parser changes cannot enforce this relationship for the internal
graph. The [remaining conversion](#next-boundary-to-convert) requires
the owner at the point of access and a way to reject a stale handle
before resolving it. Removing lifetime checks to recover the measured
performance would leave that problem in place.

Version 77 lowers peak RSS on most projects against the original
baseline and lowers instructions on most against version 75. The
repeat results still show memory and time regressions. Neither full
graph safety nor the no-regression goal has been achieved.

### Version 78 ownership changes

#### Program and API lookups

The program's lazy root ID map stores a 32-bit ordinal into its own
ordered file list. A `ProgramSource` borrows that program and exposes
the name and text. Turning its ordinal back into a file requires the
same program data. An unchanged file can appear in several programs,
so matching the root ID alone is insufficient for a checker request.

A split parse records that the tree can be retired separately from
its header. This flag follows the file even if a later program changes
the leaf policy or uses a different region registry. The ID lookup
rejects these trees before walking the children. The JSON path also
allocates its header outside scratch. Ordinary parses keep the tree
and header together.

Rust hosts implementing `CheckerHost::resolve_node_handle` now return
a `ResolvedNode` borrowing the requested program. The built-in host
leases the existing table. A custom host can call `from_ids`, which
builds an index and scans the assigned IDs for the exact file version.
That path costs a traversal per call and leaves unrelated IDs
unassigned. The checker verifies the program identity, including when
two programs have the same Rust lifetime. Public consumers get a
borrowed node view. Use `CheckerRegistry::validate_type` to verify
a type handle. Only the checker module can extract the underlying
type. The wire format is unchanged.

#### File metadata and messages

Line starts, position maps, check-JS directives, comments and mapped
file metadata now belong to the file. Empty comment lists allocate
nothing. Copies share immutable comment and mapper records.
`tsrs_spanmap` forbids unsafe code. It owns its segments and index.
Normalizing an unshared map reuses its vector. A shared map keeps its
original segments and index, so normalizing it needs a copy.

Catalog numbers are unique and sorted, checked at compile time. A
direct message resolves the number back to the static catalog entry.
Even a reference to a copy of a catalog record can point into a
short-lived region. Runtime text and serialized keys have shared
owners. An external message also owns the source and localized text.
These fields are provided at construction through `SerializedMessage`.
The public message and key views borrow their owner.

| Record in the compressed 64-bit release build | Original, bytes | Version 77, bytes | Version 78, bytes |
| --- | ---: | ---: | ---: |
| `SourceFile` | 784 | 736 | 704 |
| `Diagnostic` | 152 | 200 | 144 |
| `LazyState` | 32 | 24 | 24 |

These are inline sizes from `size_of` against the three release
libraries. They exclude separate allocations.

#### Lazy member resolution

A lazy layout has a fixed mapper and an optional thin slice of slots.
The slots retain their stable addresses for checker overlays. Removing
the separate slice descriptor saves eight bytes per populated layout
with compressed pointers. On plain 64-bit pointers the state also
shrinks from 40 to 32 bytes. On 32-bit WASI the inline state grows
from 24 to 28 bytes and loses an eight-byte descriptor when populated.

A present property list records completion, including a completed list
with no value members. Replacing the layout clears the list. A lookup
can use the symbol and slot from the current layout directly. When
filling the entire list, a recursive base lookup can replace that
layout. The checker rechecks identity after filling a missing slot
and restarts from the replacement if needed. The fork test freezes
a partially populated list and checks independent completion.

#### Verification of version 78

The reference checkout used for verification was a separate copy at
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7` with the pinned 7.1.2
client. The main checkout's reference and installed packages were left
alone. The dev and test profiles used optimization level two with
debug assertions and overflow checks. A first unoptimized run with
other suites active timed out on 13 variants at 20 seconds. The final
runs used six workers or fewer and a 180-second timeout.

| Check | Result |
| --- | --- |
| Workspace integration suites | 2,082 passed, eight ignored |
| Standard and forced lazy declaration parsing | 15,854 variants each, all six baseline kinds, only the three known UTF-8 differences |
| Fast mode with parallel programs | 15,854 variants, the same three and two known ordering differences |
| Pinned Go fourslash | 4,243 passed, 408 skipped |
| Regression fixtures | 260 passed |
| Poisoned recursion shadow checks | 172 variants with no unexpected differences |
| Poisoned integration binaries | 246 passed including the pinned JavaScript codec client |
| Shared graph | Both fork tests passed in compressed and plain pointer builds with arena poisoning |
| Miri | Seven focused cases passed with plain pointers and leak checking disabled. The existing integer-to-pointer warning remains |
| External Rust compilation | 18 valid uses compiled, 24 invalid uses rejected |
| Other checks | WASI build check, default and all-feature Clippy with warnings denied, formatting, source lint and diff checks |

A separate 446-variant fast single-threaded run with poisoned storage
differed in four orders of `circularBaseTypesCheckOrder`. Version 77
produced byte-identical differences for errors, types and symbols.
The same four differences occurred without poisoning and with lazy
members disabled. All 446 passed with `TSRS_CHECKER_ASSIGNMENT=go`.
The [earlier investigation](typescript-7.1-nightly-ports.md) describes
the effect of checker history on this fixture.

The source inventory still has 161 unsafe sites and lifetime escapes
and 15 manual thread-safety implementations. Other compiler entry
points still expose copied `P<T>` values. Source text, cross-file
links, diagnostic chains and the underlying checker graph still need
their region owners. These changes restrict the public paths above.
They do not establish lifetime safety for the whole graph.

### Version 78 catalog results

I compared the original (`9cb24ea7c20d`), version 77 (`52ebee34f`)
and version 78 on the same 14-core Apple M3 Max with 36 GB of memory.
All three builds used Rust 1.100.1, the locked release profile, full
debug information, fat LTO and no stripping. Each project used its
pinned revision from the catalog, the benchmark's clean environment
with fast mode enabled, and the same no-emit flags.

Each mode started with one warmup per binary. Three rotations with
one checker measured retired instructions. Six runs per binary with
the default checker count covered all six orders for peak RSS and
elapsed time. macOS `/usr/bin/time -l` supplied instructions and
peak RSS. A monotonic clock around each subprocess measured elapsed
time. No compiler builds or test suites ran alongside this comparison.

All 726 invocations matched on exit code, ordered diagnostic codes
and full output hashes within each project and mode. The summary uses
the median of the 22 project changes. Each cell in the project table
lists the three per-binary medians in the order above, then percentage
changes from the original and version 77. Percentages use unrounded
medians.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +0.82% | 5/22 | -1.77% | 18/22 | +4.66% | 1/22 |
| Version 77 | -0.23% | 22/22 | -0.16% | 14/22 | -0.45% | 14/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.30 / 71.90 / 71.71 (+0.58% / -0.26%) | 1873.2 / 1842.3 / 1838.0 (-1.88% / -0.23%) | 1019.6 / 1077.1 / 1061.7 (+4.14% / -1.42%) |
| xstate-main | 5.37 / 5.43 / 5.42 (+0.89% / -0.23%) | 222.9 / 216.3 / 216.5 (-2.88% / +0.08%) | 116.1 / 122.2 / 121.4 (+4.55% / -0.65%) |
| webpack | 9.17 / 9.28 / 9.26 (+0.97% / -0.24%) | 442.1 / 424.4 / 423.3 (-4.25% / -0.25%) | 147.7 / 158.2 / 153.5 (+3.95% / -2.95%) |
| mui-docs | 34.44 / 35.31 / 35.25 (+2.36% / -0.16%) | 1420.1 / 1403.5 / 1400.8 (-1.36% / -0.20%) | 1043.2 / 1117.0 / 1111.3 (+6.52% / -0.51%) |
| Compiler | 1.50 / 1.50 / 1.49 (-0.13% / -0.22%) | 73.7 / 75.4 / 75.0 (+1.70% / -0.57%) | 61.0 / 62.9 / 63.7 (+4.31% / +1.20%) |
| Compiler-Unions | 2.53 / 2.50 / 2.48 (-2.18% / -0.72%) | 78.8 / 79.9 / 79.8 (+1.26% / -0.21%) | 88.2 / 91.7 / 93.8 (+6.31% / +2.31%) |
| cal-diy | 28.14 / 27.55 / 27.49 (-2.31% / -0.22%) | 1546.5 / 1524.5 / 1529.1 (-1.12% / +0.30%) | 654.5 / 693.1 / 687.4 (+5.04% / -0.82%) |
| formbricks-web | 36.00 / 36.53 / 36.45 (+1.24% / -0.22%) | 1717.5 / 1686.2 / 1684.3 (-1.94% / -0.11%) | 732.4 / 799.4 / 797.1 (+8.83% / -0.29%) |
| supabase-studio | 39.89 / 40.48 / 40.40 (+1.28% / -0.20%) | 1424.6 / 1402.6 / 1398.9 (-1.80% / -0.27%) | 767.7 / 876.4 / 847.5 (+10.40% / -3.29%) |
| t3code-server | 30.22 / 30.98 / 30.92 (+2.34% / -0.20%) | 1416.6 / 1397.2 / 1395.9 (-1.46% / -0.09%) | 646.4 / 695.4 / 697.3 (+7.87% / +0.27%) |
| mikro-orm | 36.82 / 37.45 / 37.33 (+1.38% / -0.31%) | 1433.6 / 1408.8 / 1424.1 (-0.66% / +1.08%) | 585.7 / 632.4 / 647.0 (+10.47% / +2.32%) |
| next-packages-next | 15.20 / 15.29 / 15.25 (+0.36% / -0.27%) | 577.6 / 559.6 / 557.7 (-3.44% / -0.34%) | 232.8 / 245.7 / 245.1 (+5.28% / -0.22%) |
| next-root | 16.83 / 16.93 / 16.92 (+0.52% / -0.07%) | 437.5 / 416.9 / 417.3 (-4.62% / +0.10%) | 390.3 / 392.0 / 395.3 (+1.29% / +0.86%) |
| storybook | 8.62 / 8.88 / 8.85 (+2.62% / -0.33%) | 426.9 / 413.0 / 414.9 (-2.81% / +0.45%) | 169.0 / 174.9 / 177.8 (+5.22% / +1.66%) |
| nuxt | 8.79 / 8.82 / 8.82 (+0.33% / -0.05%) | 426.3 / 413.6 / 407.4 (-4.44% / -1.51%) | 187.5 / 200.7 / 196.5 (+4.77% / -2.12%) |
| playwright | 6.51 / 6.57 / 6.56 (+0.74% / -0.27%) | 404.2 / 394.4 / 396.8 (-1.84% / +0.60%) | 125.1 / 131.2 / 130.2 (+4.10% / -0.74%) |
| drizzle-orm | 1.53 / 1.52 / 1.52 (-0.90% / -0.15%) | 92.9 / 92.0 / 91.6 (-1.39% / -0.44%) | 44.3 / 43.7 / 44.6 (+0.76% / +2.15%) |
| typeorm | 6.85 / 6.87 / 6.86 (+0.12% / -0.12%) | 226.7 / 227.3 / 227.8 (+0.50% / +0.25%) | 171.6 / 175.2 / 174.5 (+1.73% / -0.38%) |
| date-fns | 3.13 / 2.91 / 2.89 (-7.61% / -0.54%) | 132.8 / 133.8 / 134.0 (+0.90% / +0.13%) | 135.4 / 119.1 / 119.4 (-11.76% / +0.25%) |
| opencode-core | 21.78 / 22.18 / 22.11 (+1.51% / -0.32%) | 1610.0 / 1589.2 / 1574.3 (-2.22% / -0.94%) | 871.1 / 911.1 / 882.9 (+1.36% / -3.09%) |
| lobehub | 153.54 / 157.18 / 156.46 (+1.91% / -0.46%) | 5737.5 / 5730.4 / 5708.7 (-0.50% / -0.38%) | 4278.6 / 4637.4 / 4544.1 (+6.21% / -2.01%) |
| sentry | 72.80 / 73.97 / 73.81 (+1.39% / -0.21%) | 1916.0 / 1883.8 / 1882.8 (-1.73% / -0.05%) | 1220.5 / 1279.1 / 1271.0 (+4.14% / -0.63%) |

Instructions fell against version 77 on all 22 projects. Of 66
same-round comparisons, 58 were lower. On 12 projects every measured
version 78 sample was below every version 77 sample. Against the
original, date-fns was the only project with lower median elapsed
time. The largest increases were on MikroORM (+10.47%) and Supabase
Studio (+10.40%). Inline size reductions and a lower median RSS
do not imply that every workload uses less peak memory.

#### Rechecking the increases in version 78

The repeat set includes every project with higher elapsed time or
peak RSS than version 77, every project with higher peak RSS than the
original and the three largest slowdowns against the original. The
overlap leaves 14 projects. Each had a new warmup and 12 measured
default-checker runs per binary, covering each of the six orders
twice. All 546 invocations agreed on exit status, ordered diagnostic
codes and output hashes. These runs are separate from the catalog.

| Baseline | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: |
| Original | -1.46% | 9/14 | +4.68% | 2/14 |
| Version 77 | -0.17% | 10/14 | +0.05% | 7/14 |

| Project | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: |
| xstate-main | 223.6 / 216.1 / 215.3 (-3.73% / -0.37%) | 118.7 / 122.3 / 123.6 (+4.16% / +1.06%) |
| Compiler | 73.6 / 75.4 / 75.1 (+1.96% / -0.45%) | 61.5 / 62.1 / 61.1 (-0.70% / -1.64%) |
| Compiler-Unions | 78.6 / 80.1 / 79.9 (+1.69% / -0.19%) | 91.5 / 93.5 / 93.4 (+2.05% / -0.06%) |
| cal-diy | 1545.1 / 1520.8 / 1522.8 (-1.44% / +0.13%) | 715.0 / 751.5 / 756.5 (+5.80% / +0.67%) |
| formbricks-web | 1709.8 / 1684.0 / 1684.7 (-1.47% / +0.04%) | 828.5 / 877.7 / 888.6 (+7.25% / +1.24%) |
| supabase-studio | 1426.2 / 1407.1 / 1406.8 (-1.36% / -0.03%) | 922.6 / 995.3 / 970.4 (+5.19% / -2.49%) |
| t3code-server | 1414.6 / 1393.3 / 1391.3 (-1.65% / -0.15%) | 843.7 / 902.7 / 892.9 (+5.83% / -1.09%) |
| mikro-orm | 1426.4 / 1419.9 / 1429.1 (+0.19% / +0.65%) | 871.2 / 906.3 / 921.0 (+5.71% / +1.62%) |
| next-root | 438.8 / 417.9 / 417.3 (-4.90% / -0.15%) | 485.5 / 502.1 / 494.9 (+1.93% / -1.45%) |
| storybook | 425.3 / 414.6 / 414.8 (-2.47% / +0.06%) | 249.2 / 261.0 / 264.2 (+6.04% / +1.26%) |
| playwright | 408.7 / 398.3 / 397.5 (-2.73% / -0.20%) | 198.8 / 211.0 / 210.1 (+5.64% / -0.45%) |
| drizzle-orm | 93.2 / 92.1 / 91.7 (-1.66% / -0.46%) | 56.9 / 57.5 / 57.6 (+1.18% / +0.17%) |
| typeorm | 225.8 / 227.4 / 226.9 (+0.48% / -0.24%) | 220.4 / 224.6 / 226.9 (+2.92% / +1.00%) |
| date-fns | 133.2 / 134.3 / 133.9 (+0.53% / -0.28%) | 161.6 / 144.0 / 142.3 (-11.93% / -1.20%) |

Against version 77, the initial slowdowns on Compiler and
Compiler-Unions did not persist. MikroORM had the largest increases
in both elapsed time (+1.62%) and peak RSS (+0.65%) on repeat.
Storybook retained higher medians for both metrics as well.
Elapsed time varied substantially between the two sessions. For
example, the original MikroORM binary took 585.7 ms in the first
session and 871.2 ms in the second. Compare binaries within a session.

To check for ordering effects, each block pairs a rotation with its
reverse. The table shows the median of the six geometric mean time
ratios and how often version 78 took longer. The repeat subset has
no consistent overall speedup against version 77. Most projects
remained slower than the original.

| Project | Elapsed vs original | Slower blocks | Elapsed vs 77 | Slower blocks |
| --- | ---: | ---: | ---: | ---: |
| xstate-main | +4.38% | 6/6 | +1.31% | 4/6 |
| Compiler | +1.32% | 5/6 | -0.51% | 2/6 |
| Compiler-Unions | +2.46% | 6/6 | +0.02% | 3/6 |
| cal-diy | +4.95% | 5/6 | -1.23% | 1/6 |
| formbricks-web | +6.22% | 6/6 | +1.12% | 5/6 |
| supabase-studio | +4.20% | 5/6 | -2.89% | 1/6 |
| t3code-server | +6.73% | 6/6 | -0.97% | 2/6 |
| mikro-orm | +6.35% | 6/6 | +0.36% | 4/6 |
| next-root | +2.65% | 5/6 | -0.90% | 1/6 |
| storybook | +5.44% | 6/6 | +0.78% | 4/6 |
| playwright | +4.32% | 6/6 | -1.24% | 3/6 |
| drizzle-orm | +0.64% | 4/6 | +0.56% | 3/6 |
| typeorm | +3.15% | 5/6 | +1.05% | 5/6 |
| date-fns | -11.97% | 0/6 | +0.75% | 4/6 |

### Version 79 host and protocol lifetimes

Seven explicit lifetime escapes are gone. The inventory now records
96 platform and library boundaries, 54 allocator entries and four logic
entries. Three process-lifetime allocations remain in the allocator for
thread arenas and overflow descriptors for packed strings and slices.
The two `P::get` implementations still borrow a copyable handle without
retaining its region. Arena-backed static strings and slices can escape
as well. The ownership changes below do not fix either case.

- Open protocol strings no longer enter a process-wide intern table.
  `Method` and 17 string enums borrow known literals and own unknown
  values. These newtypes lose `Copy` and grow from 16 to 24 bytes
  on this 64-bit build. Cloning an unknown value copies its string.
- The command-line driver accepts a shared system. The CLI, WASM and
  benchmark runners retain it through callbacks and release it after use.
  Both borrowed entry points remain. The benchmark invocation now returns
  an `Arc`. Weak-reference checks cover project, incremental and build
  emits with tracing enabled.
- Watch handles retain the registry and backend, so a locally constructed
  watcher can go out of scope. Final release requests backend shutdown,
  wakes the debounce worker and removes its callback cycle. This costs one
  shared allocation per watcher and saves 16 bytes per handle on arm64.
  The test runner uses static harness option declarations and borrows the
  filesystem and working directory during type dumps.

The previous watcher registry retained pointers to local watchers forever.
A registration now holds the same state as the watcher. Closing after
the watcher has gone out of scope still removes the correct registration.
A lifecycle check confirms that final release drops the callback captured
by a local watcher. The Go harness options in the test runner keep their
original order, with four extra options chained after the compiler list.

The protocol change affects construction and borrowing in the Rust API.
For a dynamic value `s: String`, use `CodeActionKind(s.into())`. Shared
constants and decoded extensions have the same wire representation.
The generated code and its handwritten callers now clone or borrow values
as needed. `RequestInfo` and `NotificationInfo` also lose `Copy`.

#### Protocol name retention

A fresh process decoded 250,000 pairs of JSON strings as `Method` and
`CodeActionKind`, dropping each pair before the next. The first workload
used a distinct extension name in each string. The second cycled through
16 pairs of names. Both exercised the public decoding API and produced
the same checksum across versions. The binaries linked the corresponding
release libraries. Each workload had one warmup and six runs per version,
alternating which binary went first. These are medians, with version 78
on the left and version 79 on the right.

| Client extension names | Instructions, millions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| Unique | 2,202.54 / 2,026.28 | 51.55 / 2.02 | 119.23 / 87.22 |
| Sixteen repeated pairs | 2,052.68 / 2,085.20 | 1.97 / 2.02 | 86.52 / 89.16 |

Peak RSS fell 96.1% with unique extensions. Repeated extensions used
48 KiB more at peak, retired 1.58% more instructions and took 3.05%
longer. The old process-wide table could reuse these strings across
messages. Known protocol constants still borrow their names. Neither
workload measures a complete editor session.

#### Verification of version 79

The separate reference checkout matched the workspace pin
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. Regenerating the protocol
source matched byte for byte. Formatting, source lint and all-target
Clippy with warnings denied passed, including Clippy with all features.

Each of the default, parallel fast and forced lazy runs covered all
15,854 compiler and conformance variants with all six baseline kinds.
There were three documented invalid UTF-8 differences in each mode.
Fast mode also exhibited two documented ordering differences.
All 260 regression runs passed. The pinned Go Fourslash harness reported
4,243 passes and 408 skips. The 246 focused checks with arena poisoning
included the pinned JavaScript codec client.

The workspace run passed 2,085 cases and ignored eight. Two children
running imported lint cases stalled waiting for input. I stopped both,
which failed the aggregate lint baseline check. The isolated rerun
of the complete lint binary passed all 157 cases. Including that rerun,
2,086 workspace cases passed and eight were ignored.

Three additional compile-only checks accepted functions that returned
a `P<u32>`, `&'static str` and `&'static [u32]` from a region dropped on
return. These functions were never run. Both builds still need an owner
at lookup and protection against rollback of published records.

### Version 79 catalog results

The comparison used four release builds on the same 14-core Apple M3
Max with 36 GB of memory. The original was `9cb24ea7c20d`. Version 78
was `2896026de`. Version 79 was `691eef8b7`. The separate checked AST
experiment was `89c68ef0`. All four used Rust 1.100.1, the locked release
profile, fat LTO, full debug information and no stripping. Compiler
fingerprints and all 22 project revisions matched before measurement.

The benchmark used the catalog’s clean fast environment and no-emit
flags. Each project and mode had one warmup and four measured runs per
binary. Each build ran in each position once and followed each other
build once. The starting order rotated across projects. No other builds
or suites were active. macOS `/usr/bin/time -l` reported retired
instructions for one checker and peak RSS for the default checker count.
Elapsed time used the default checker count and a monotonic clock around
the subprocess. All 880 invocations matched on exit status, ordered
diagnostic codes and full output hashes within each project and mode.

The summary gives medians of the 22 per-project changes. Each project row
lists the original, version 78 and version 79 medians, followed by the
percentage changes from the original and version 78 respectively. The
percentages use unrounded values.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +0.69% | 4/22 | -1.59% | 19/22 | +4.40% | 1/22 |
| Version 78 | −0.003% | 11/22 | +0.05% | 10/22 | +0.19% | 9/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.40 / 70.81 / 70.77 (+0.53% / -0.06%) | 1874.2 / 1842.8 / 1844.9 (-1.56% / +0.11%) | 889.2 / 950.8 / 945.8 (+6.36% / -0.53%) |
| xstate-main | 5.38 / 5.42 / 5.43 (+0.78% / +0.04%) | 223.8 / 215.6 / 215.8 (-3.58% / +0.12%) | 116.9 / 122.1 / 122.1 (+4.46% / -0.01%) |
| webpack | 9.16 / 9.27 / 9.26 (+1.01% / -0.11%) | 443.3 / 429.8 / 429.9 (-3.02% / +0.03%) | 140.3 / 148.7 / 150.8 (+7.46% / +1.37%) |
| mui-docs | 33.29 / 34.07 / 34.11 (+2.47% / +0.11%) | 1414.0 / 1397.3 / 1395.2 (-1.33% / -0.15%) | 1058.8 / 1108.9 / 1108.7 (+4.72% / -0.01%) |
| Compiler | 1.50 / 1.50 / 1.50 (-0.09% / -0.10%) | 73.6 / 75.2 / 75.0 (+1.93% / -0.30%) | 59.5 / 61.0 / 60.9 (+2.31% / -0.30%) |
| Compiler-Unions | 2.53 / 2.48 / 2.48 (-2.19% / +0.01%) | 78.8 / 79.6 / 79.3 (+0.65% / -0.35%) | 90.7 / 92.8 / 92.9 (+2.45% / +0.07%) |
| cal-diy | 27.24 / 27.47 / 27.48 (+0.89% / +0.04%) | 1544.0 / 1521.2 / 1510.1 (-2.19% / -0.73%) | 677.4 / 694.0 / 696.0 (+2.74% / +0.29%) |
| formbricks-web | 35.94 / 36.44 / 36.45 (+1.43% / +0.03%) | 1716.2 / 1686.3 / 1687.6 (-1.67% / +0.08%) | 737.4 / 784.4 / 793.7 (+7.63% / +1.18%) |
| supabase-studio | 40.40 / 40.95 / 40.41 (+0.03% / -1.33%) | 1422.2 / 1396.5 / 1401.6 (-1.45% / +0.36%) | 803.3 / 858.3 / 877.7 (+9.27% / +2.27%) |
| t3code-server | 30.22 / 30.92 / 30.92 (+2.33% / -0.01%) | 1408.1 / 1397.4 / 1389.7 (-1.31% / -0.55%) | 672.1 / 731.6 / 722.7 (+7.53% / -1.21%) |
| mikro-orm | 36.82 / 37.33 / 37.34 (+1.39% / +0.00%) | 1437.3 / 1426.3 / 1425.7 (-0.81% / -0.04%) | 628.1 / 666.5 / 675.6 (+7.55% / +1.36%) |
| next-packages-next | 15.19 / 15.25 / 15.25 (+0.39% / -0.01%) | 580.9 / 558.5 / 555.9 (-4.31% / -0.46%) | 234.0 / 246.4 / 247.3 (+5.71% / +0.39%) |
| next-root | 16.74 / 16.86 / 16.84 (+0.60% / -0.13%) | 439.6 / 417.4 / 420.2 (-4.41% / +0.68%) | 390.7 / 401.3 / 403.0 (+3.13% / +0.42%) |
| storybook | 8.60 / 8.83 / 8.84 (+2.71% / +0.07%) | 423.6 / 413.0 / 409.8 (-3.24% / -0.75%) | 173.3 / 180.1 / 177.0 (+2.13% / -1.72%) |
| nuxt | 8.77 / 8.80 / 8.80 (+0.31% / -0.04%) | 421.4 / 405.2 / 408.4 (-3.07% / +0.79%) | 190.2 / 200.9 / 204.8 (+7.68% / +1.97%) |
| playwright | 6.52 / 6.55 / 6.55 (+0.54% / +0.00%) | 409.3 / 391.6 / 387.8 (-5.26% / -0.98%) | 124.9 / 132.8 / 128.0 (+2.51% / -3.63%) |
| drizzle-orm | 1.54 / 1.52 / 1.52 (-0.88% / +0.23%) | 93.2 / 91.4 / 91.7 (-1.61% / +0.25%) | 43.2 / 43.7 / 44.0 (+1.86% / +0.64%) |
| typeorm | 6.84 / 6.83 / 6.85 (+0.27% / +0.36%) | 227.2 / 226.5 / 227.0 (-0.10% / +0.22%) | 171.0 / 172.1 / 172.2 (+0.73% / +0.09%) |
| date-fns | 3.15 / 2.90 / 2.85 (-9.48% / -1.69%) | 133.9 / 133.4 / 134.6 (+0.51% / +0.94%) | 133.2 / 117.7 / 112.9 (-15.20% / -4.05%) |
| opencode-core | 21.79 / 22.12 / 22.12 (+1.53% / +0.02%) | 1612.0 / 1588.6 / 1565.3 (-2.89% / -1.47%) | 912.4 / 985.1 / 952.0 (+4.34% / -3.36%) |
| lobehub | 153.58 / 157.06 / 156.40 (+1.83% / -0.42%) | 5740.3 / 5706.7 / 5715.4 (-0.43% / +0.15%) | 4506.3 / 4695.9 / 4777.7 (+6.02% / +1.74%) |
| sentry | 73.95 / 75.09 / 75.02 (+1.46% / -0.09%) | 1910.3 / 1883.5 / 1886.0 (-1.27% / +0.13%) | 1852.2 / 1908.8 / 1928.7 (+4.13% / +1.04%) |

#### Repeating the largest increases in version 79

The three largest elapsed increases against version 78 and the three
largest peak RSS increases covered five distinct projects. Each had
one further warmup and 12 alternating default-checker pairs. All 130
invocations matched on exit status, diagnostic codes and output. The
first two columns of results show version 78 and version 79 medians.
For each block of two pairs in opposite order, I took the geometric
mean of the two elapsed ratios. The final columns show the median of
those six changes and how often version 79 took longer.

| Project | RSS, MiB | Elapsed, ms | Paired elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: |
| supabase-studio | 1398.3 / 1398.8 (+0.03%) | 1071.3 / 1098.6 (+2.55%) | +1.16% | 4/6 |
| next-root | 417.9 / 417.6 (-0.05%) | 444.8 / 435.5 (-2.10%) | -3.29% | 2/6 |
| nuxt | 407.8 / 407.3 (-0.13%) | 227.8 / 228.4 (+0.30%) | +0.21% | 3/6 |
| date-fns | 133.9 / 133.3 (-0.42%) | 114.1 / 117.0 (+2.50%) | -1.29% | 2/6 |
| lobehub | 5709.5 / 5715.0 (+0.10%) | 5277.1 / 5230.4 (-0.88%) | -0.24% | 3/6 |

All three of the largest initial RSS increases reversed on repeat.
LobeHub still used 5.5 MiB more at peak. Its elapsed increase reversed.
Nuxt was slower in three of six blocks. Supabase Studio was slower
in four, with a median paired increase of 1.16%. The results do not
establish the absence of regressions. The larger slowdown against
the original compiler remains.

#### Checked AST comparison

The same rotations also measured the checked AST experiment in
`89c68ef0`. Its table uses the original, version 78 and the experiment
in that order. The experiment adds checked records, safe owned UTF-8
conversion and field access through Rust matches on top of the host
changes. Compared with version 78 it increased retired instructions
on every project. Elapsed time increased on 19 of 22. The median peak
RSS change was +0.03%. None of these measurements establish a way to
replace the existing record access without a performance cost.

The first implementation loaded tags repeatedly in generated accessors.
An optimized probe of `declaration_data().is_some()` had 56 distinct
load sites across its branches. The final code has one, keeps the
24-byte node header, accounts for over-aligned payloads, and shares a
single symbol link read between payload lookup and owner selection.
An early seven-project screen showed +6.64% instructions at the median
relative to version 78. Reusing the tag reduced this to +4.36%. The
final variant measured +2.84% on the same seven projects. Other jobs
were active in the preliminary screens. The full catalog results below
were measured with those jobs stopped.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +3.52% | 1/22 | -1.67% | 19/22 | +6.23% | 1/22 |
| Version 78 | +2.71% | 0/22 | +0.03% | 10/22 | +1.20% | 3/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.40 / 70.81 / 73.47 (+4.37% / +3.76%) | 1874.2 / 1842.8 / 1840.0 (-1.82% / -0.15%) | 889.2 / 950.8 / 960.7 (+8.04% / +1.04%) |
| xstate-main | 5.38 / 5.42 / 5.57 (+3.52% / +2.76%) | 223.8 / 215.6 / 215.9 (-3.57% / +0.13%) | 116.9 / 122.1 / 122.4 (+4.75% / +0.27%) |
| webpack | 9.16 / 9.27 / 9.59 (+4.69% / +3.54%) | 443.3 / 429.8 / 426.9 (-3.70% / -0.67%) | 140.3 / 148.7 / 154.5 (+10.08% / +3.84%) |
| mui-docs | 33.29 / 34.07 / 34.72 (+4.30% / +1.91%) | 1414.0 / 1397.3 / 1397.9 (-1.14% / +0.04%) | 1058.8 / 1108.9 / 1091.8 (+3.12% / -1.54%) |
| Compiler | 1.50 / 1.50 / 1.55 (+3.59% / +3.59%) | 73.6 / 75.2 / 74.9 (+1.87% / -0.36%) | 59.5 / 61.0 / 63.6 (+6.88% / +4.15%) |
| Compiler-Unions | 2.53 / 2.48 / 2.55 (+0.54% / +2.80%) | 78.8 / 79.6 / 79.5 (+0.96% / -0.05%) | 90.7 / 92.8 / 96.4 (+6.34% / +3.88%) |
| cal-diy | 27.24 / 27.47 / 28.20 (+3.52% / +2.65%) | 1544.0 / 1521.2 / 1522.1 (-1.42% / +0.06%) | 677.4 / 694.0 / 703.7 (+3.88% / +1.41%) |
| formbricks-web | 35.94 / 36.44 / 37.57 (+4.53% / +3.08%) | 1716.2 / 1686.3 / 1684.8 (-1.83% / -0.09%) | 737.4 / 784.4 / 800.1 (+8.50% / +1.99%) |
| supabase-studio | 40.40 / 40.95 / 41.41 (+2.50% / +1.11%) | 1422.2 / 1396.5 / 1399.4 (-1.60% / +0.20%) | 803.3 / 858.3 / 886.0 (+10.30% / +3.23%) |
| t3code-server | 30.22 / 30.92 / 31.73 (+5.02% / +2.62%) | 1408.1 / 1397.4 / 1390.0 (-1.29% / -0.53%) | 672.1 / 731.6 / 739.7 (+10.06% / +1.11%) |
| mikro-orm | 36.82 / 37.33 / 38.08 (+3.42% / +2.00%) | 1437.3 / 1426.3 / 1431.6 (-0.40% / +0.37%) | 628.1 / 666.5 / 672.0 (+6.98% / +0.82%) |
| next-packages-next | 15.19 / 15.25 / 15.65 (+3.05% / +2.64%) | 580.9 / 558.5 / 555.2 (-4.43% / -0.58%) | 234.0 / 246.4 / 250.0 (+6.86% / +1.48%) |
| next-root | 16.74 / 16.86 / 17.28 (+3.25% / +2.50%) | 439.6 / 417.4 / 417.5 (-5.03% / +0.02%) | 390.7 / 401.3 / 406.5 (+4.03% / +1.30%) |
| storybook | 8.60 / 8.83 / 9.09 (+5.68% / +2.96%) | 423.6 / 413.0 / 406.3 (-4.08% / -1.61%) | 173.3 / 180.1 / 183.5 (+5.86% / +1.87%) |
| nuxt | 8.77 / 8.80 / 9.04 (+3.02% / +2.66%) | 421.4 / 405.2 / 408.4 (-3.07% / +0.79%) | 190.2 / 200.9 / 201.8 (+6.12% / +0.49%) |
| playwright | 6.52 / 6.55 / 6.79 (+4.12% / +3.57%) | 409.3 / 391.6 / 392.6 (-4.07% / +0.26%) | 124.9 / 132.8 / 130.9 (+4.85% / -1.43%) |
| drizzle-orm | 1.54 / 1.52 / 1.57 (+2.10% / +3.25%) | 93.2 / 91.4 / 91.5 (-1.73% / +0.13%) | 43.2 / 43.7 / 44.0 (+1.81% / +0.59%) |
| typeorm | 6.84 / 6.83 / 7.04 (+2.96% / +3.05%) | 227.2 / 226.5 / 228.4 (+0.52% / +0.83%) | 171.0 / 172.1 / 173.9 (+1.74% / +1.09%) |
| date-fns | 3.15 / 2.90 / 2.97 (-5.68% / +2.43%) | 133.9 / 133.4 / 133.5 (-0.35% / +0.08%) | 133.2 / 117.7 / 116.3 (-12.70% / -1.21%) |
| opencode-core | 21.79 / 22.12 / 22.55 (+3.51% / +1.97%) | 1612.0 / 1588.6 / 1567.1 (-2.78% / -1.35%) | 912.4 / 985.1 / 998.0 (+9.38% / +1.31%) |
| lobehub | 153.58 / 157.06 / 159.61 (+3.93% / +1.63%) | 5740.3 / 5706.7 / 5709.2 (-0.54% / +0.04%) | 4506.3 / 4695.9 / 4794.9 (+6.40% / +2.11%) |
| sentry | 73.95 / 75.09 / 77.19 (+4.39% / +2.80%) | 1910.3 / 1883.5 / 1881.8 (-1.49% / -0.09%) | 1852.2 / 1908.8 / 1918.3 (+3.57% / +0.50%) |

### Version 80 program and file ownership

`664457644` moved the finished declaration store into each program. Checkers
hold it strongly and the program keeps a weak reference. Dropping the last
checker releases the store. The same declaration in two programs can have
different results and no global key depends on the program's address.

`8aee0ed48` changed the split-file registry to store identities and region
owners. Classification considers just the files reachable from the program.
A nested parser restores the previous root parse state on return and during
unwinding. A file header and its source text now stay together when a separate
region owns the tree. When the loader uses the permanent thread arena, this
can retain source bytes longer than the tree.

`d38c2c260` replaced the address used as the missing-list sentinel with
an explicit indirect list. The compressed list header stays at 16 bytes.
A missing list needs a separate record. The formatter retains just the
ranges it needs from diagnostics.

The dev builds used the pinned Go reference at
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`. The final focused run passed
254 integration cases with four ignored. The normal, fast and forced-lazy
runs each covered all 15,854 variants and six baseline kinds. There were
three, five and three known differences respectively. All 260 regression
runs passed.

### Version 80 catalog results

This run compared `9cb24ea7c20d`, `a551b9057` (the version 79 compiler)
and `d38c2c260`. Each project row gives the three medians in that order,
then the changes from the first and second build. The summary gives
medians of the per-project changes computed before rounding.

The three builds used the locked release profile with fat LTO, full debug
information and no stripping on the same 14-core Apple M3 Max with
36 GB of memory and Rust 1.100.1. All 22 public project revisions and the
compiler build settings matched. The benchmark used the catalog's clean
fast environment and no-emit flags. After a warmup per build, project and
mode, the order rotated across three runs with one checker and six runs
with the default checker count. The last three default orders reversed
the first three. macOS `/usr/bin/time -l` supplied single-checker retired
instructions and default-checker peak RSS. Elapsed time includes process
startup and uses the default checker count. The 726 invocations matched
within each project and mode on exit status, ordered diagnostic codes
and full output hashes. Some short development checks ran concurrently.
No release builds ran during measurement. Small elapsed changes should
be interpreted cautiously.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +0.88% | 3/22 | -1.67% | 19/22 | +4.06% | 1/22 |
| Version 79 | +0.04% | 9/22 | +0.02% | 10/22 | -0.12% | 13/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.22 / 70.82 / 70.70 (+0.68% / -0.17%) | 1881.2 / 1840.8 / 1845.6 (-1.89% / +0.26%) | 843.5 / 882.0 / 891.2 (+5.66% / +1.05%) |
| xstate-main | 5.38 / 5.43 / 5.42 (+0.68% / -0.11%) | 223.3 / 216.0 / 215.5 (-3.47% / -0.21%) | 115.0 / 120.4 / 118.9 (+3.41% / -1.27%) |
| webpack | 9.16 / 9.27 / 9.26 (+1.07% / -0.06%) | 438.2 / 424.3 / 424.2 (-3.19% / -0.01%) | 139.0 / 147.1 / 151.1 (+8.69% / +2.74%) |
| mui-docs | 33.27 / 34.50 / 34.20 (+2.81% / -0.86%) | 1420.5 / 1402.1 / 1395.2 (-1.78% / -0.49%) | 1038.8 / 1092.3 / 1090.4 (+4.97% / -0.17%) |
| Compiler | 1.50 / 1.50 / 1.50 (+0.02% / +0.04%) | 73.8 / 74.9 / 75.0 (+1.73% / +0.21%) | 61.1 / 63.5 / 62.0 (+1.45% / -2.31%) |
| Compiler-Unions | 2.53 / 2.48 / 2.48 (-2.13% / +0.01%) | 78.5 / 79.5 / 79.8 (+1.63% / +0.32%) | 90.8 / 92.9 / 91.6 (+0.87% / -1.43%) |
| cal-diy | 27.25 / 27.52 / 27.54 (+1.09% / +0.08%) | 1540.6 / 1518.6 / 1522.1 (-1.20% / +0.23%) | 656.7 / 677.2 / 675.6 (+2.88% / -0.23%) |
| formbricks-web | 35.96 / 36.50 / 36.43 (+1.31% / -0.19%) | 1708.9 / 1688.6 / 1688.6 (-1.19% / +0.00%) | 716.5 / 756.7 / 760.4 (+6.12% / +0.49%) |
| supabase-studio | 39.94 / 40.46 / 40.43 (+1.22% / -0.08%) | 1422.5 / 1400.2 / 1400.7 (-1.53% / +0.04%) | 765.3 / 830.9 / 838.0 (+9.51% / +0.86%) |
| t3code-server | 30.21 / 30.91 / 30.93 (+2.37% / +0.06%) | 1418.9 / 1386.5 / 1396.4 (-1.59% / +0.71%) | 598.7 / 657.7 / 658.0 (+9.90% / +0.04%) |
| mikro-orm | 36.82 / 37.34 / 37.36 (+1.45% / +0.05%) | 1437.5 / 1415.1 / 1431.9 (-0.39% / +1.19%) | 566.4 / 616.2 / 621.9 (+9.79% / +0.92%) |
| next-packages-next | 15.19 / 15.24 / 15.25 (+0.40% / +0.05%) | 578.3 / 561.1 / 560.4 (-3.11% / -0.13%) | 227.8 / 245.5 / 244.2 (+7.18% / -0.54%) |
| next-root | 16.78 / 16.84 / 16.84 (+0.34% / -0.00%) | 437.2 / 418.2 / 417.4 (-4.53% / -0.20%) | 385.3 / 394.6 / 393.8 (+2.21% / -0.21%) |
| storybook | 8.62 / 8.85 / 8.85 (+2.59% / -0.01%) | 423.3 / 411.2 / 414.3 (-2.13% / +0.75%) | 169.5 / 172.4 / 175.8 (+3.74% / +2.00%) |
| nuxt | 8.78 / 8.80 / 8.81 (+0.39% / +0.12%) | 420.0 / 407.8 / 408.8 (-2.67% / +0.24%) | 187.1 / 194.8 / 193.9 (+3.64% / -0.47%) |
| playwright | 6.51 / 6.54 / 6.54 (+0.49% / +0.07%) | 410.6 / 396.1 / 395.9 (-3.57% / -0.05%) | 125.9 / 128.2 / 130.1 (+3.37% / +1.47%) |
| drizzle-orm | 1.54 / 1.52 / 1.52 (-1.27% / +0.14%) | 93.0 / 91.6 / 91.7 (-1.39% / +0.10%) | 46.5 / 46.8 / 46.7 (+0.53% / -0.01%) |
| typeorm | 6.86 / 6.88 / 6.87 (+0.14% / -0.12%) | 227.1 / 226.8 / 226.5 (-0.24% / -0.12%) | 174.0 / 178.4 / 178.2 (+2.42% / -0.08%) |
| date-fns | 3.14 / 2.90 / 2.90 (-7.66% / +0.04%) | 132.7 / 133.9 / 134.0 (+1.01% / +0.06%) | 141.5 / 123.2 / 122.9 (-13.16% / -0.20%) |
| opencode-core | 21.77 / 22.12 / 22.13 (+1.65% / +0.06%) | 1598.9 / 1588.1 / 1570.9 (-1.76% / -1.09%) | 807.8 / 936.8 / 875.0 (+8.33% / -6.60%) |
| lobehub | 154.78 / 156.47 / 157.72 (+1.90% / +0.80%) | 5734.7 / 5715.5 / 5708.0 (-0.47% / -0.13%) | 4580.9 / 4885.1 / 4922.9 (+7.47% / +0.77%) |
| sentry | 74.09 / 75.04 / 75.17 (+1.46% / +0.17%) | 1912.7 / 1885.6 / 1879.0 (-1.76% / -0.35%) | 1486.9 / 1606.4 / 1552.0 (+4.37% / -3.39%) |

### Version 81 borrowed allocations, scanning and emit

`aada74160` added `ArenaPtr<'owner, T>` and direct allocation through
`Region::allocator`. The guard borrows the owner and serializes allocation.
The resulting handle can outlive the guard while the owner stays borrowed.
Copies, slices and text carry that borrow, including through atomic
publication. A private proof of initialization supplies the allocation's
layout and lifetime. The legacy `P<T>` alias still uses a static lifetime
for compiler allocations selected through thread state. A handle copied
out of that path can still outlive its region.

`eacca9019` made scanner inputs and saved states borrow text. A
`TokenStorage` owns decoded text for standalone scans, including the
language service, linter and scanner oracle. The parser still provides
a separate allocator because its graph stores static text. Regular
expression scanning borrows the current scanner. The scanner crate
forbids unsafe code.

`52f9ede27` passes a mutable checker directly through generated child
visits, including recursive copies and binding names. `5c1734191` gives
the emit resolver temporary ownership of the pooled checker. A guard
restores it even when the callback panics. The thread-local value
identifies the active resolver and contains no checker reference.
This removed the scoped TLS dependency.

The core tests passed in both pointer modes. The borrow probes included
owner escape, cross-thread use of a non-Sync field and publication in a
static cell. Eleven allocation probes and seven scanner probes produced
the expected compiler results in each mode. Miri passed two direct region
cases and three scanner cases. Three AST traversal cases passed with a
warning about the existing integer-to-pointer conversion in
`arena_neighbor`. The scanner workspace run passed 2,093 cases with eight
ignored. The pinned reference fourslash run passed 4,243 cases with 408
skipped. The final seven-crate run passed 655 cases. All three compiler
and conformance configurations and all regression cases gave the version
80 results. Both strict Clippy configurations and the source checks passed.

#### Other layouts measured separately

The seven-project comparisons of checked projections increased median
instructions over version 79. The relative payload, offset table, tag
and symbol experiments added 2.95%, 2.12%, 1.65% and 0.59% respectively.
Duplicating a name filter grew the compressed resolved members record from
24 to 32 bytes for a median instruction change of −0.03% on eight projects.
An extra indirection for immutable member tables raised median instructions 0.24%
across nine projects relative to the scanner build. None of those layouts
is part of version 81.

### Version 81 catalog results

The same methodology compared `9cb24ea7c20d`, the scanner build
`eacca9019` and the resolver build `5c1734191`. The columns give medians
in that order followed by changes from the original and scanner builds.
The checked-out Rust sources, build scripts and manifests matched those
commits. Short single-job development checks ran during parts of this
comparison. The three release builds were already complete.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +1.05% | 4/22 | -1.65% | 18/22 | +3.78% | 3/22 |
| Scanner | -0.01% | 13/22 | +0.08% | 6/22 | -0.77% | 14/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 70.28 / 71.75 / 70.75 (+0.66% / -1.40%) | 1881.3 / 1841.4 / 1844.4 (-1.96% / +0.16%) | 889.1 / 917.4 / 915.0 (+2.92% / -0.26%) |
| xstate-main | 5.38 / 5.43 / 5.42 (+0.90% / -0.17%) | 223.4 / 216.3 / 216.0 (-3.29% / -0.12%) | 115.3 / 120.1 / 119.8 (+3.95% / -0.24%) |
| webpack | 9.16 / 9.26 / 9.27 (+1.19% / +0.10%) | 440.0 / 427.4 / 423.9 (-3.66% / -0.81%) | 137.0 / 148.2 / 151.4 (+10.52% / +2.17%) |
| mui-docs | 34.45 / 35.28 / 35.25 (+2.30% / -0.10%) | 1422.8 / 1397.2 / 1397.7 (-1.77% / +0.03%) | 1037.5 / 1099.6 / 1067.7 (+2.92% / -2.90%) |
| Compiler | 1.50 / 1.50 / 1.49 (-0.07% / -0.18%) | 73.6 / 74.9 / 75.0 (+1.95% / +0.18%) | 60.3 / 63.4 / 61.8 (+2.53% / -2.49%) |
| Compiler-Unions | 2.53 / 2.48 / 2.48 (-2.20% / -0.01%) | 78.6 / 79.3 / 79.5 (+1.11% / +0.22%) | 90.8 / 93.3 / 92.7 (+2.10% / -0.62%) |
| cal-diy | 27.32 / 27.50 / 27.52 (+0.74% / +0.05%) | 1541.5 / 1519.9 / 1522.2 (-1.25% / +0.15%) | 637.9 / 679.7 / 670.9 (+5.18% / -1.30%) |
| formbricks-web | 36.03 / 37.45 / 36.48 (+1.25% / -2.60%) | 1719.8 / 1679.1 / 1684.1 (-2.08% / +0.29%) | 866.4 / 764.0 / 779.5 (-10.03% / +2.02%) |
| supabase-studio | 40.94 / 41.50 / 41.52 (+1.40% / +0.05%) | 1421.4 / 1397.3 / 1397.8 (-1.66% / +0.04%) | 885.0 / 966.0 / 976.6 (+10.35% / +1.10%) |
| t3code-server | 30.56 / 31.25 / 31.25 (+2.27% / +0.01%) | 1407.9 / 1384.6 / 1390.1 (-1.26% / +0.39%) | 612.5 / 685.0 / 676.9 (+10.51% / -1.18%) |
| mikro-orm | 37.14 / 37.68 / 37.67 (+1.43% / -0.02%) | 1446.1 / 1423.4 / 1408.0 (-2.63% / -1.08%) | 577.3 / 636.0 / 611.0 (+5.83% / -3.94%) |
| next-packages-next | 15.18 / 15.25 / 15.25 (+0.47% / +0.03%) | 577.5 / 558.2 / 558.9 (-3.22% / +0.12%) | 229.9 / 243.2 / 236.7 (+2.96% / -2.67%) |
| next-root | 16.76 / 16.84 / 16.84 (+0.48% / +0.01%) | 435.6 / 418.9 / 416.8 (-4.33% / -0.52%) | 440.1 / 548.7 / 499.0 (+13.40% / -9.05%) |
| storybook | 8.61 / 8.85 / 8.85 (+2.76% / -0.04%) | 424.4 / 411.9 / 410.5 (-3.27% / -0.35%) | 171.3 / 170.9 / 176.3 (+2.91% / +3.17%) |
| nuxt | 8.79 / 8.82 / 9.23 (+5.03% / +4.69%) | 426.9 / 405.3 / 406.2 (-4.85% / +0.21%) | 188.1 / 193.5 / 190.0 (+0.99% / -1.82%) |
| playwright | 6.52 / 6.55 / 6.55 (+0.54% / -0.00%) | 402.2 / 396.8 / 396.8 (-1.36% / +0.00%) | 123.8 / 129.8 / 130.8 (+5.59% / +0.76%) |
| drizzle-orm | 1.53 / 1.52 / 1.51 (-1.03% / -0.26%) | 93.0 / 91.6 / 91.7 (-1.39% / +0.07%) | 45.7 / 45.5 / 45.1 (-1.31% / -0.92%) |
| typeorm | 6.85 / 6.87 / 6.86 (+0.16% / -0.12%) | 226.6 / 227.0 / 226.7 (+0.06% / -0.12%) | 170.4 / 174.2 / 178.1 (+4.55% / +2.24%) |
| date-fns | 3.14 / 2.90 / 2.91 (-7.41% / +0.25%) | 133.6 / 133.8 / 134.5 (+0.71% / +0.51%) | 140.7 / 121.0 / 117.6 (-16.38% / -2.76%) |
| opencode-core | 21.77 / 22.12 / 22.11 (+1.57% / -0.06%) | 1595.7 / 1570.2 / 1580.6 (-0.95% / +0.66%) | 816.3 / 871.0 / 904.7 (+10.83% / +3.87%) |
| lobehub | 153.59 / 156.43 / 156.48 (+1.88% / +0.03%) | 5738.8 / 5712.0 / 5717.0 (-0.38% / +0.09%) | 3879.5 / 4221.5 / 4340.0 (+11.87% / +2.81%) |
| sentry | 72.86 / 75.05 / 73.91 (+1.43% / -1.53%) | 1912.2 / 1879.4 / 1880.6 (-1.65% / +0.07%) | 1137.6 / 1208.1 / 1178.8 (+3.62% / -2.43%) |

All 726 invocations matched on status, ordered diagnostic codes and
output hash within each project and mode. The largest increase in
instructions against the original was Nuxt at 5.03%. A further warmup
and 18 interleaved single-checker measurements per build on Nuxt gave
8.78–9.53 billion instructions for the original, 8.79–9.46 billion
for the scanner build and 8.83–9.40 billion for the resolver build.
The resolver median fell 1.69% from the original and rose 2.34% from
the scanner build. The additional instruction-only run overlapped with
development tests. The first difference did not reproduce reliably.

### Version 82 typed records and temporary declaration types

In `a01f0a959` an unregistered `RecordArena<T>` owns its storage and
carries the drop requirements of `T`. The [Rustonomicon's discussion of drop checking](https://doc.rust-lang.org/nomicon/phantom-data.html)
describes the case of a type with a field that has drop glue and an
owning marker. The storage runs the destructors and the marker makes the
record type invariant, so a caller cannot shorten its lifetime to insert
a short-lived dependency. Cycles that only read their neighbors while
live can own buffers. If a destructor reads a reference, its referent
must still be alive when the arena drops. Scoped threads can read Sync
records. The arena itself has a single allocator.

`501f017b` introduced borrowed packed slices and strings. An overflow
descriptor can now borrow the same owner as the record. Static inputs
still use permanent storage for overflow descriptors. `b4a56b7f`
made the declaration builder own its temporary pseudo-types, parameters,
properties and lists. Nested lists borrow their shortest-lived input.
The keyword constants have a separate process-wide owner. The AST
references inside these records still depend on the original graph.

The core suites passed 209 cases with compressed handles and 203 with
plain handles. All 34 compile probes per mode behaved as expected,
including rejecting a self-reading destructor, an outliving slice and
publication in a static cell. Miri passed the four new arena and
descriptor cases and two pseudochecker cases, with the existing AST
projection warning. The two pseudochecker cases passed with poisoned
regions in both modes. The normal, fast and forced-lazy compiler
results matched version 80, as did all 260 regression runs. The
32-bit WASI core check, formatting, source lint and strict Clippy in
both configurations passed.

### Versions 83 and 84 borrowed links and declaration caches

`34df9a066` makes a header link, a tagged link and both alternatives
of a pointer pair carry the borrow of their referents. Publishing a
link through a shared cell preserves that borrow. The core and AST
suites passed 210 and 60 cases with compression, 204 and 60 without
it. All 46 compile probes per mode and the Miri publication case
passed. AST fields still select the static lifetime.

In `8b367cade` the declaration builder owns its three lookup tables.
Serialized types, module specifiers and synthesized scopes live with
the builder. A replay retains a reference-counted entry and releases
the table borrow before calling back into the builder. The editor
shares identifier symbols within a single request and borrows the
state of the import visitor on the stack. A compiler integration
case checks the request boundary. The normal, fast and forced-lazy
runs each compared all 15,854 compiler and conformance variants,
with the same 3, 5 and 3 known differences. All 260 regression runs
passed. The pinned Go fourslash harness passed 4,243 cases and skipped
408.

### Version 84 catalog results

The three binaries are `9cb24ea7c20d`, `b4a56b7f2` and `8b367cade`,
in that order. Each cell compares the last binary to the first two.
The build settings and rotation follow version 81. Each project had
one warmup per mode, three single-checker runs for retired instructions
and six default-checker runs for peak RSS and elapsed time per binary.
The last three default rounds reverse the order of the first three.
All 726 invocations agreed on exit status and output within each project
and mode.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +0.85% | 5/22 | -1.57% | 18/22 | +4.38% | 2/22 |
| Version 82 | +0.01% | 9/22 | +0.01% | 10/22 | -0.07% | 11/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.34 / 70.79 / 70.69 (-0.91% / -0.13%) | 1875.9 / 1838.5 / 1844.8 (-1.66% / +0.34%) | 888.8 / 944.1 / 960.0 (+8.02% / +1.69%) |
| xstate-main | 5.37 / 5.42 / 5.42 (+0.83% / -0.07%) | 223.4 / 215.7 / 216.2 (-3.22% / +0.25%) | 117.8 / 124.0 / 121.7 (+3.33% / -1.84%) |
| webpack | 9.17 / 9.26 / 9.26 (+0.88% / -0.06%) | 439.6 / 428.6 / 424.9 (-3.34% / -0.85%) | 152.6 / 163.2 / 175.2 (+14.81% / +7.31%) |
| mui-docs | 33.44 / 34.16 / 34.24 (+2.42% / +0.25%) | 1418.8 / 1391.8 / 1399.2 (-1.38% / +0.54%) | 1072.7 / 1084.6 / 1140.9 (+6.36% / +5.19%) |
| Compiler | 1.49 / 1.50 / 1.49 (-0.07% / -0.17%) | 73.8 / 75.1 / 75.1 (+1.80% / +0.07%) | 63.0 / 62.7 / 63.6 (+1.02% / +1.47%) |
| Compiler-Unions | 2.53 / 2.48 / 2.48 (-2.06% / +0.01%) | 78.9 / 79.9 / 79.6 (+0.95% / -0.34%) | 92.2 / 94.6 / 91.3 (-0.94% / -3.44%) |
| cal-diy | 27.25 / 27.50 / 27.51 (+0.97% / +0.04%) | 1541.7 / 1525.5 / 1520.4 (-1.38% / -0.33%) | 633.1 / 673.2 / 661.6 (+4.49% / -1.73%) |
| formbricks-web | 35.97 / 36.48 / 36.49 (+1.45% / +0.02%) | 1709.0 / 1688.1 / 1684.3 (-1.45% / -0.23%) | 726.3 / 760.4 / 757.3 (+4.27% / -0.41%) |
| supabase-studio | 39.93 / 40.60 / 41.50 (+3.94% / +2.23%) | 1417.8 / 1397.4 / 1397.5 (-1.43% / +0.01%) | 791.3 / 859.5 / 865.1 (+9.33% / +0.65%) |
| t3code-server | 30.25 / 30.94 / 30.95 (+2.32% / +0.01%) | 1419.1 / 1396.0 / 1391.6 (-1.94% / -0.31%) | 634.3 / 675.9 / 667.8 (+5.28% / -1.20%) |
| mikro-orm | 36.85 / 37.38 / 37.38 (+1.45% / +0.02%) | 1432.4 / 1432.4 / 1431.6 (-0.06% / -0.06%) | 580.8 / 621.1 / 621.3 (+6.97% / +0.03%) |
| next-packages-next | 15.18 / 15.25 / 15.27 (+0.59% / +0.09%) | 577.0 / 556.8 / 559.0 (-3.11% / +0.40%) | 231.5 / 245.9 / 244.6 (+5.66% / -0.52%) |
| next-root | 16.78 / 16.86 / 16.87 (+0.48% / +0.05%) | 436.9 / 418.0 / 418.1 (-4.30% / +0.02%) | 388.2 / 395.6 / 398.9 (+2.76% / +0.83%) |
| storybook | 8.60 / 8.84 / 8.84 (+2.79% / +0.01%) | 425.6 / 414.5 / 414.1 (-2.70% / -0.08%) | 168.5 / 174.3 / 173.5 (+2.99% / -0.42%) |
| nuxt | 8.79 / 8.82 / 8.82 (+0.39% / +0.02%) | 427.8 / 409.0 / 409.4 (-4.30% / +0.09%) | 188.6 / 194.4 / 193.7 (+2.67% / -0.38%) |
| playwright | 6.51 / 6.55 / 6.55 (+0.65% / +0.01%) | 402.0 / 395.9 / 394.6 (-1.86% / -0.35%) | 120.3 / 129.8 / 127.7 (+6.16% / -1.61%) |
| drizzle-orm | 1.54 / 1.52 / 1.52 (-1.12% / +0.20%) | 93.2 / 91.7 / 91.7 (-1.60% / -0.05%) | 45.6 / 45.0 / 45.8 (+0.45% / +1.63%) |
| typeorm | 6.84 / 6.86 / 6.85 (+0.09% / -0.14%) | 226.6 / 227.4 / 227.6 (+0.47% / +0.09%) | 168.6 / 172.4 / 174.1 (+3.22% / +0.98%) |
| date-fns | 3.14 / 2.90 / 2.90 (-7.67% / -0.26%) | 133.1 / 133.6 / 133.7 (+0.41% / +0.08%) | 131.0 / 116.4 / 116.5 (-11.05% / +0.13%) |
| opencode-core | 21.77 / 22.11 / 22.11 (+1.55% / -0.01%) | 1598.6 / 1572.3 / 1574.1 (-1.53% / +0.12%) | 836.3 / 891.7 / 893.2 (+6.80% / +0.16%) |
| lobehub | 154.85 / 156.51 / 156.50 (+1.07% / -0.01%) | 5737.1 / 5711.1 / 5706.4 (-0.54% / -0.08%) | 4030.3 / 4245.3 / 4238.4 (+5.16% / -0.16%) |
| sentry | 72.75 / 74.15 / 73.93 (+1.63% / -0.29%) | 1914.6 / 1881.9 / 1882.8 (-1.66% / +0.04%) | 1186.7 / 1232.5 / 1219.1 (+2.74% / -1.08%) |

A separate catalog run compared version 82 with the original compiler.
Median instructions rose 0.89%, peak RSS fell 1.70% and elapsed time
rose 4.81%. A candidate that verified a symbol record through a second
load from the end of its allocation increased instructions on all 22
projects by a median 0.69% against version 82. Peak RSS rose 0.01%
and elapsed time fell 0.19%. A second candidate stored a Rust enum
of typed AST payloads in the header and used a compact source range to
keep the compressed header at 24 bytes. It increased instructions on
all seven screening projects by a median 3.21% against version 82.
Neither change landed.

### Versions 85 through 87 graph allocation

`180729247` makes the generic mapped and paged link stores borrow
the arena that owns their records. Clearing or dropping an index leaves
retained handles valid until the arena drops. The checker's specialized
link pages are separate. In `9a97d555`, a record writer for a pair can
split into writers for its two fields. Both borrow the same storage.
Nested pairs support more record types without a separate chunk per
type. Each destructor is registered for the actual value. Following
[the distinction in rustc's arena design](https://rustc-dev-guide.rust-lang.org/memory.html),
a separate allocation path accepts values without drop glue, including
cells. A compile-time assertion rejects types needing destruction.

In `61568d165`, [per-owner thread-local storage](https://docs.rs/thread_local/1.1.10/thread_local/struct.ThreadLocal.html)
keeps chunks from every worker alive for the whole graph. A worker can
borrow its allocator once. Writers stay local and Sync records can
cross scoped threads. The graph tracks the drop requirements of its
records even after the allocating thread exits. A new case builds a
cycle across two waves of workers and checks that all references to a
drop witness are released. The graph is a building block for the
compiler migration. It does not own the main AST or checker graph yet.

The core suites passed 213 cases with compressed handles and 207 with
plain handles. All 77 compile probes behaved as expected in each mode.
The probes include rejecting a borrowed worker result after its graph
drops, sending a local writer and a destructor reading another record
during teardown. Miri with strict provenance passed the worker case
and the three focused writer and link store cases using plain pointers.
Formatting, strict Clippy with default and all features, source checks
and the WASI core check passed.

### Versions 88 and 89 resolver caches

The module specifier cache now shares compiled regexes with readers.
The test inserts 1,002 patterns and looks up the first again, crossing
the Go cache's eviction limit. Thread arena usage grew by 32,096 bytes
before `1c6b76c93` and by zero afterwards. This measures arena retention
only. The cache still owns heap allocations for its live regexes.

Resolution data and package caches now use shared owners. A directory
entry owns its spelling. When a case-insensitive lookup corrects the
spelling it shares the parsed package with the original entry. An editor
registry can retain the entry after dropping the resolver and release it
on the last snapshot drop. Sharing an entry no longer requires keeping
a package region or scanning entries for their owners. Compiler options
and the main syntax and type graphs still have arena handles.

Three package cache cases passed strict-provenance Miri with plain
pointers, including the last-reader release check. The pinned compiler
suites ran 15,854 cases per mode. Normal, fast and forced lazy parsing
had only the 3, 5 and 3 known differences. All 260 regressions and 4,243
enabled fourslash cases passed, with 408 fourslash cases skipped.

### Version 89 catalog results

Columns show `9cb24ea7c20d`, `8b367cade` and `9f4653329`.
The two percentages compare the last binary against the first and
second, respectively. With the version 84 release settings and rotation,
each binary had one warmup in each mode, three single-checker instruction
runs and six default-checker runs for RSS and time. All 726 invocations
matched on exit status and output within each project and mode.

| Baseline | Instructions | Lower on | Peak RSS | Lower on | Elapsed | Lower on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | +0.78% | 6/22 | -1.73% | 19/22 | +4.91% | 6/22 |
| Version 84 | -0.04% | 15/22 | -0.10% | 15/22 | +0.49% | 10/22 |

| Project | Instructions, billions | Peak RSS, MiB | Elapsed, ms |
| --- | ---: | ---: | ---: |
| vscode | 71.29 / 70.72 / 70.75 (-0.76% / +0.04%) | 1879.7 / 1838.5 / 1840.0 (-2.11% / +0.08%) | 860.0 / 898.7 / 894.9 (+4.05% / -0.43%) |
| xstate-main | 5.56 / 5.43 / 5.42 (-2.55% / -0.26%) | 222.6 / 215.7 / 215.6 (-3.18% / -0.07%) | 119.5 / 125.9 / 132.1 (+10.60% / +4.91%) |
| webpack | 9.16 / 9.32 / 9.27 (+1.16% / -0.51%) | 441.1 / 425.4 / 423.6 (-3.98% / -0.42%) | 142.1 / 146.7 / 150.3 (+5.77% / +2.42%) |
| mui-docs | 33.32 / 34.07 / 34.10 (+2.32% / +0.06%) | 1425.1 / 1398.2 / 1399.2 (-1.82% / +0.07%) | 1069.3 / 1101.6 / 1085.4 (+1.50% / -1.48%) |
| Compiler | 1.49 / 1.50 / 1.50 (+0.10% / -0.17%) | 73.7 / 75.1 / 75.1 (+2.02% / +0.06%) | 60.7 / 61.8 / 60.2 (-0.75% / -2.51%) |
| Compiler-Unions | 2.53 / 2.48 / 2.48 (-2.26% / -0.05%) | 78.6 / 79.9 / 79.7 (+1.36% / -0.31%) | 94.3 / 95.6 / 95.6 (+1.35% / -0.08%) |
| cal-diy | 27.26 / 27.54 / 27.50 (+0.89% / -0.13%) | 1542.9 / 1523.3 / 1519.5 (-1.52% / -0.25%) | 727.6 / 724.8 / 707.7 (-2.73% / -2.36%) |
| formbricks-web | 36.98 / 37.49 / 37.53 (+1.48% / +0.08%) | 1723.2 / 1693.6 / 1692.3 (-1.79% / -0.08%) | 1443.2 / 1682.9 / 1579.4 (+9.44% / -6.15%) |
| supabase-studio | 40.98 / 41.53 / 41.55 (+1.38% / +0.04%) | 1429.0 / 1402.7 / 1404.1 (-1.74% / +0.10%) | 941.9 / 1027.0 / 1038.0 (+10.20% / +1.07%) |
| t3code-server | 30.56 / 30.94 / 30.94 (+1.25% / -0.02%) | 1417.6 / 1392.4 / 1386.3 (-2.21% / -0.44%) | 785.1 / 858.3 / 871.5 (+11.01% / +1.54%) |
| mikro-orm | 36.85 / 37.70 / 37.71 (+2.35% / +0.03%) | 1436.8 / 1435.4 / 1425.3 (-0.80% / -0.70%) | 672.3 / 700.0 / 694.5 (+3.30% / -0.78%) |
| next-packages-next | 15.19 / 15.26 / 15.25 (+0.41% / -0.07%) | 577.8 / 561.0 / 560.9 (-2.91% / -0.01%) | 249.6 / 249.5 / 244.3 (-2.14% / -2.11%) |
| next-root | 16.79 / 16.82 / 16.86 (+0.43% / +0.24%) | 438.1 / 418.8 / 418.8 (-4.42% / -0.01%) | 407.1 / 415.1 / 401.5 (-1.38% / -3.29%) |
| storybook | 8.60 / 8.86 / 8.84 (+2.86% / -0.12%) | 425.1 / 413.7 / 411.5 (-3.20% / -0.53%) | 186.1 / 193.0 / 199.8 (+7.38% / +3.54%) |
| nuxt | 8.78 / 8.83 / 8.81 (+0.36% / -0.13%) | 427.6 / 407.4 / 408.9 (-4.36% / +0.38%) | 210.0 / 199.9 / 209.2 (-0.38% / +4.61%) |
| playwright | 6.52 / 6.56 / 6.56 (+0.66% / -0.01%) | 404.1 / 398.7 / 398.2 (-1.46% / -0.13%) | 140.4 / 154.8 / 155.5 (+10.81% / +0.51%) |
| drizzle-orm | 1.54 / 1.52 / 1.51 (-1.90% / -0.48%) | 93.2 / 91.7 / 91.6 (-1.70% / -0.14%) | 44.9 / 45.0 / 45.3 (+1.03% / +0.83%) |
| typeorm | 6.87 / 6.86 / 6.83 (-0.51% / -0.43%) | 226.9 / 227.9 / 226.9 (+0.02% / -0.45%) | 171.0 / 190.2 / 197.8 (+15.70% / +4.00%) |
| date-fns | 3.14 / 2.90 / 2.88 (-8.25% / -0.85%) | 133.7 / 134.7 / 133.4 (-0.21% / -0.96%) | 179.9 / 146.8 / 151.8 (-15.62% / +3.46%) |
| opencode-core | 21.92 / 22.25 / 22.45 (+2.42% / +0.87%) | 1598.3 / 1570.5 / 1570.9 (-1.72% / +0.03%) | 863.7 / 945.1 / 927.8 (+7.41% / -1.83%) |
| lobehub | 155.18 / 157.91 / 157.86 (+1.73% / -0.03%) | 5741.0 / 5726.8 / 5712.4 (-0.50% / -0.25%) | 3824.3 / 4159.2 / 4207.9 (+10.03% / +1.17%) |
| sentry | 72.83 / 73.93 / 73.90 (+1.46% / -0.04%) | 1913.8 / 1880.8 / 1884.6 (-1.52% / +0.20%) | 1163.8 / 1237.9 / 1243.7 (+6.87% / +0.47%) |

### Versions 90 through 98 ownership changes

The deferred mapper now stores the parent node and source types inline
(`fa9666131`). It computes the requested argument on the first matching
source. This preserves lazy evaluation and removes the boxed callbacks
that captured graph handles. Programs now share an owned symlink cache
across edits (`691077fcd`). Its last reader releases the directory and
link records. The class fields and decorator transforms keep their
lexical state on local stacks (`9a7b45ac6`). This gives the records a
drop point even when an emit pass unwinds.

`6115c7b3d` lets a graph adopt a source string without copying its
bytes. Breadth-first traversal accepts nodes borrowed from the graph
(`aaf0c715d`). A `GraphBuffer` (`0dcba28a8`) can keep a worker's
chunks through a bounded batch of short parses. Only dropless or
independently owned data can go there. Each graph keeps its own typed
writers so a record that reads a borrow during destruction always drops
before its source. The buffer appends until the last owner drops. It
does not reset storage under live handles.

The language server's logger and progress reporter hold weak references
to the outgoing queue, context and related output state (`4e9e15376`).
Neither needs to access a project, parse cache or checker.

The core tests passed in both pointer modes (216 compressed, 210 plain).
In each mode, 88 compile checks accepted valid borrows and rejected the
expected lifetime, drop and transfer errors. The buffer and string tests
passed strict-provenance Miri in plain mode. The emitter run passed 123
tests. Normal, fast and forced lazy parsing retained the 3, 5 and 3 known
differences in 15,854 variants per mode, and all 260 regressions passed.
The output change passed 80 language server, 209 API and 4 WebAssembly tests.

### Version 98 WebAssembly diagnostic replies

`593c2378a` serializes one diagnostic while its file is available.
The request retains the output bytes. It no longer accumulates a vector
of graph handles or builds a second tree of all responses before writing.

For this comparison both modules used `tools/wasm/build.sh` with
`WASM_OPT=none` at `0dcba28a8`, with the reply changes in the second
module. Node 26.15.1 ran each fresh instance with `--liftoff-only` and
the in-memory host. Inputs were one valid assignment or the specified
number of different string-to-number assignments with Unicode text.
Both used JSON replies, `--noEmit --ignoreConfig --skipLibCheck`,
one warmup and 19 measured runs per case, alternating order. All exit
statuses and JSON bytes matched. Medians include the Node process in
the instruction, peak RSS and elapsed measurements. Linear memory is
the final size of WebAssembly memory in each instance.

| Diagnostics | Instructions (billions) | Peak RSS (MiB) | Elapsed (ms) | Linear memory (MiB) |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 1.470 → 1.468 | 102.59 → 102.56 | 101.20 → 101.39 | 100.31 → 100.31 |
| 7,500 | 2.780 → 2.752 | 139.69 → 129.34 | 166.97 → 164.35 | 121.44 → 111.25 |
| 25,000 | 5.955 → 5.749 | 214.84 → 179.28 | 321.83 → 309.36 | 175.56 → 140.19 |

At 25,000 diagnostics peak RSS fell 16.55% and instructions fell 3.46%
with both lower in all 19 pairs. Elapsed time fell 3.87% with 18 of
19 pairs lower. The clean case took 0.19% longer at the median and was
faster in 8 of 19 pairs. No clean-case speedup is claimed. All 18 Node
integration cases passed with native and WebAssembly binaries built at
the same revision so incremental metadata matched. These measurements
cover WebAssembly only. The native compiler's graph lifetime and catalog
performance goals remain open.

## Checker and symbol storage

The earlier broader experiment changed several hot paths together. The new
comparison starts at version 9 and isolates subsets of those changes. The
compiler still publishes the same AST and assigns the same IDs. The first part of this round changed ownership in four places.
The [last part](#checker-scopes-shared-state-and-recursion) also changed
the visitor, overlays, semantic types and recursion.

- The binder collects forward edges on a reusable stack. A local label becomes
  a graph object only at a join. The binder crate forbids unsafe code. Flow
  nodes and deferred member lists use typed representations. Two lists that
  share one lazy record keep separate locations.
- The checker owns initialized link records and drops them with their store.
  A recursive check keeps a typed slot number and borrows the record again
  after growth. A slot belongs to its originating checker. The type distinguishes
  record kinds but cannot distinguish two stores of the same kind. Forks clone
  initialized records and mutable tails. This can cost more than the old lazy
  overlay when many forks read a large seed. The retirement estimate now includes
  link capacity. It excludes nested heap allocations and allocator overhead.
- A mapper variant carries its actual payload. A pair of targets can use an
  aligned handle. Other arrays have a separate target descriptor. The fixing
  and non-fixing inference mappers require an existing context handle. A scoped
  snapshot marks retained mappers as escaped before returning them. Recycling
  is internal and still relies on correctly identifying all escaping handles.
- An insertion-ordered symbol table owns its entries and hash index. Its first
  two entries are inline. Linear tables grow into indexed tables at 17 entries
  or when reserved above 16. A 32-bit filter rejects misses. Every hit checks
  the stored name. The owner key and access to an adjacent payload are private.
  No public setter can change the shared-data tag or invalidate the first
  declaration through the underlying storage cell.

Compressed 64-bit builds keep a 16-byte node list, 16-byte flow node,
16-byte mapper, 16-byte value-symbol record and 24-byte symbol table. With plain
64-bit pointers the mapper and value-symbol record grow to 24 and 32 bytes.
A plain symbol entry is 12 bytes and a plain table is 32 bytes. The sizes
include the table's checked borrow state and exclude heap storage and arena overhead.

For Rust clients, link getters now borrow their store. Use
`InferenceContextExt` on `P<InferenceContext>` to obtain a mapper. Use
`Checker::with_inference_snapshot` for an independent snapshot. The raw
recycler is private to the checker. `InferenceFlags` uses a byte. Symbol callers
can read `shared_data_owner()` and `declaration_storage()`. The static reference
wrapper follows Rust's auto traits. A shared packed slice requires a thread-safe
element type. The old `OwnedTaggedStrCell` and `alloc_slice_aligned4` helper are gone.

### Selecting the storage layout

Versions 10 and 11 moved links out of the graph, added capacity accounting
and made the lazy mapped table a single owned value. Version 12 replaced
packed mapper payloads. Version 13 added the typed pair and initialized fresh
symbol links in one operation. Against the original build its eight-project
screen had medians of −1.21% instructions, −1.97% peak RSS and +2.17% elapsed.
The median elapsed change after balancing order was +1.62%. Switching between
versions 11 and 13 barely changed the instruction count.

Versions 14 and 15 compared a single vector per store with append-only
pages. Versions 16 and 17 added typed symbol tables and inference snapshots.
The earlier broad experiment also tried inline entries, together with a
different borrow guard, larger symbols and different ownership throughout the
graph. This time the table keeps a small negative lookup filter in every
variant and shares the existing publication protocol. The safe, checked read
of a first declaration was revisited because the declaration list and the
raw layout key are now private and common table lookups have changed.

The following screens used four measured pairs per project after a warmup.
Only the single-checker retired instruction count was used during concurrent
builds. Variability in the smaller workloads makes these screening results
insufficient for choosing a final layout.

| Version | Projects | Median instruction change | Higher medians |
| --- | ---: | ---: | ---: |
| 14, flat vector | 8 | −1.55% | 0 |
| 15, paged | 8 | −1.06% | 1 |
| 16, inline symbols | 8 | −1.15% | 0 |
| 17, revised symbol lookup | 8 | −1.16% | 0 |

Version 18 repeated the flat-vector comparison on the new symbol layout,
after the builds finished. The table compares 18 with 17 directly. Each
project has four single-checker pairs and eight default-checker pairs after
warmup. The status and output matched on all runs. A flat vector trades
simpler indexing for more peak memory on all nine projects, so the working
tree keeps pages of at most 1,022 initialized records. With two unused offsets
per page, indexing uses shifts and masks while small values can fit their
allocator size class including the trailer.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | -0.20% | +3.45% | -0.18% | +1.01% | 2/4 |
| xstate-main | -0.45% | +3.29% | -0.81% | -0.61% | 0/4 |
| webpack | -0.67% | +2.89% | +1.48% | +0.94% | 2/4 |
| Compiler | -0.63% | +2.82% | +1.10% | +1.31% | 3/4 |
| Compiler-Unions | -0.62% | +2.39% | -0.82% | -1.18% | 1/4 |
| nuxt | -0.48% | +2.12% | +0.36% | +0.26% | 2/4 |
| playwright | -0.65% | +4.47% | +3.12% | +1.54% | 3/4 |
| drizzle-orm | -0.03% | +0.05% | -0.30% | +0.58% | 2/4 |
| typeorm | -0.17% | +3.15% | +1.01% | -0.69% | 2/4 |

### Tracking the slower checker paths

Version 17 was the first full comparison with checker pages and typed symbol
tables. After one warmup, the comparison used four single-checker pairs and
ten default-checker pairs per project. The median instruction count fell on
17 projects and peak memory fell on 21. Elapsed time rose on 16 and its
median rose 1.75%, or 0.70% when balancing opposite orders. The diagnostic
workload used 1.86% fewer instructions and 35.16% less memory and finished
2.21% sooner.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.23 → 69.74 (-0.69%) | 1876.9 → 1851.9 (-1.33%) | 911.7 → 907.9 (-0.42%) | Match |
| xstate-main | 5.28 → 5.26 (-0.44%) | 223.7 → 216.6 (-3.21%) | 117.0 → 117.2 (+0.13%) | Match |
| webpack | 9.08 → 8.96 (-1.39%) | 446.4 → 431.7 (-3.29%) | 139.7 → 138.5 (-0.81%) | Match |
| mui-docs | 34.00 → 34.07 (+0.20%) | 1420.1 → 1401.6 (-1.30%) | 1039.0 → 1017.0 (-2.12%) | Match |
| Compiler | 1.47 → 1.43 (-2.70%) | 73.7 → 73.6 (-0.15%) | 61.9 → 60.1 (-2.81%) | Match |
| Compiler-Unions | 2.51 → 2.49 (-0.70%) | 78.8 → 78.2 (-0.71%) | 92.4 → 91.8 (-0.74%) | Match |
| cal-diy | 27.13 → 27.06 (-0.25%) | 1543.4 → 1523.3 (-1.30%) | 627.7 → 646.7 (+3.03%) | Match |
| formbricks-web | 35.84 → 35.72 (-0.34%) | 1710.9 → 1683.0 (-1.63%) | 731.6 → 751.5 (+2.72%) | Match |
| supabase-studio | 40.10 → 39.35 (-1.85%) | 1423.7 → 1399.1 (-1.73%) | 787.7 → 790.4 (+0.34%) | Match |
| t3code-server | 30.22 → 30.11 (-0.38%) | 1411.8 → 1395.8 (-1.14%) | 620.7 → 637.0 (+2.62%) | Match |
| mikro-orm | 36.76 → 37.29 (+1.42%) | 1439.3 → 1426.3 (-0.90%) | 572.7 → 594.5 (+3.81%) | Match |
| next-packages-next | 15.08 → 15.06 (-0.09%) | 579.1 → 563.5 (-2.70%) | 231.6 → 234.3 (+1.19%) | Match |
| next-root | 16.48 → 16.37 (-0.69%) | 437.3 → 424.5 (-2.94%) | 386.8 → 395.3 (+2.21%) | Match |
| storybook | 8.48 → 8.42 (-0.71%) | 423.8 → 410.9 (-3.03%) | 166.7 → 171.0 (+2.57%) | Match |
| nuxt | 8.72 → 8.81 (+1.07%) | 425.1 → 407.7 (-4.08%) | 186.9 → 194.0 (+3.79%) | Match |
| playwright | 6.47 → 6.36 (-1.72%) | 403.7 → 398.2 (-1.38%) | 121.3 → 124.1 (+2.35%) | Match |
| drizzle-orm | 1.48 → 1.44 (-2.40%) | 93.0 → 90.2 (-3.03%) | 45.6 → 46.2 (+1.37%) | Match |
| typeorm | 6.70 → 6.62 (-1.20%) | 226.5 → 226.9 (+0.17%) | 174.4 → 176.1 (+0.96%) | Match |
| date-fns | 2.86 → 2.58 (-9.64%) | 132.9 → 130.7 (-1.66%) | 133.4 → 114.5 (-14.18%) | Match |
| opencode-core | 21.84 → 22.09 (+1.16%) | 1598.9 → 1592.8 (-0.38%) | 799.0 → 860.6 (+7.71%) | Match |
| lobehub | 154.61 → 155.34 (+0.48%) | 5738.0 → 5682.8 (-0.96%) | 3937.5 → 4149.9 (+5.39%) | Match |
| sentry | 73.30 → 72.94 (-0.48%) | 1912.4 → 1884.7 (-1.45%) | 1130.1 → 1154.0 (+2.12%) | Match |

The repeat used twelve new pairs for each metric that increased, with
both wall time and RSS collected whenever either had increased. A block
combines two consecutive pairs run in opposite orders. All six timed
blocks were slower for supabase-studio, t3code-server and mikro-orm.
The last of those also retired more instructions in every pair.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| xstate-main | — | -3.38% | +0.76% | +0.56% | 3/6 |
| mui-docs | +0.14% | — | — | — | — |
| cal-diy | — | -1.88% | +3.71% | +2.67% | 5/6 |
| formbricks-web | — | -1.54% | +1.10% | +1.07% | 4/6 |
| supabase-studio | — | -1.76% | +3.24% | +6.11% | 6/6 |
| t3code-server | — | -1.46% | +3.25% | +2.20% | 6/6 |
| mikro-orm | +1.43% | +0.04% | +4.75% | +1.86% | 6/6 |
| next-packages-next | — | -2.39% | -1.00% | -1.12% | 1/6 |
| next-root | — | -3.08% | +2.96% | -0.02% | 3/6 |
| storybook | — | -3.02% | +1.02% | +0.46% | 4/6 |
| nuxt | -0.57% | -3.87% | +1.10% | +1.87% | 4/6 |
| playwright | — | -2.43% | -0.99% | -0.47% | 2/6 |
| drizzle-orm | — | -3.08% | +2.17% | +0.12% | 3/6 |
| typeorm | — | +0.15% | +0.78% | +1.20% | 4/6 |
| opencode-core | +0.25% | -0.25% | +3.17% | +2.11% | 4/6 |
| lobehub | +0.51% | -0.70% | +0.37% | -0.81% | 3/6 |
| sentry | — | -1.30% | +0.59% | +0.97% | 4/6 |

On mikro-orm a separate rotation ran the original compiler and versions
9 through 17 with one checker. Only instruction counts are used here.
A second single-checker run was active for part of the rotation. Counts
rose at multiple steps. No single layout change explained the slowdown.

| Version | Instructions, billions | Change from original |
| --- | ---: | ---: |
| 9 | 36.348 | -1.101% |
| 10 | 37.065 | +0.850% |
| 11 | 36.811 | +0.161% |
| 12 | 37.113 | +0.981% |
| 13 | 37.226 | +1.290% |
| 14 | 37.019 | +0.727% |
| 15 | 37.017 | +0.720% |
| 16 | 37.543 | +2.153% |
| 17 | 37.468 | +1.947% |

Version 19 tried carrying a symbol record number from the first cache
lookup through the resolution workers. It also read mapper variants directly
when no instantiation was needed. The screen below compares it to the
original. All four balanced blocks were slower on mikro-orm. The next
experiment restored the earlier symbol resolution path.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | -1.31% | -2.25% | +0.69% | +1.96% | 2/4 |
| mui-docs | +0.68% | -1.24% | -1.69% | +0.25% | 2/4 |
| Compiler | -2.06% | +0.13% | +2.65% | +0.91% | 2/4 |
| cal-diy | +0.10% | -1.83% | +1.25% | +1.18% | 3/4 |
| t3code-server | +0.82% | -0.85% | +0.20% | +0.62% | 3/4 |
| mikro-orm | +2.10% | +0.52% | +5.04% | +4.38% | 4/4 |
| nuxt | -0.35% | -4.82% | -3.13% | -3.66% | 2/4 |
| typeorm | -0.86% | -0.27% | +1.13% | +0.64% | 3/4 |
| opencode-core | +0.18% | -0.40% | +3.27% | +3.34% | 3/4 |

Version 20 doubled the filter width and specialized the length calculation.
Against version 19 the larger table increased peak RSS on four projects.
Order-balanced timing rose on two projects. Each of these two screens
used four single-checker and eight default-checker pairs after a warmup.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | -0.22% | -0.31% | -1.24% | -0.54% | 2/4 |
| Compiler | -0.15% | +0.05% | +0.94% | +0.38% | 3/4 |
| mikro-orm | +0.17% | +0.27% | -2.59% | -3.80% | 0/4 |
| nuxt | -0.17% | +0.49% | -1.09% | -0.14% | 1/4 |
| typeorm | +0.05% | -0.33% | -3.16% | -5.28% | 1/4 |
| opencode-core | -0.17% | +1.53% | +2.77% | +1.75% | 2/4 |

### Symbol names and conditional mapper ownership

Version 21 keeps the smaller symbol filter and stores the table and first
declaration tags in the check flags word. Flag updates validate and preserve
the layout bits. Names use `PackedStr`, retiring the separate conversion
through an integer and the long-name copy. Tests cover names of 16,383 and
65,535 bytes, tag changes on the shared owner and mutations through an
instance. The core packed representation still relies on its arena for
long-name descriptors.

Conditional instantiation now keeps a non-copyable token that owns the
right to recycle a mapper and its temporary targets. The constructor
stores single targets by value. Reclamation consumes the token and reads
the target list from the mapper. This removes the opportunity to pass a
different list to the recycler. It still requires that all other uses of
the handle have finished or the mapper was marked as escaped. Unchanged
signature sources stay borrowed. New mapped members initialize their
link records in one operation.

### Reusing active mapper storage

Version 22 ported the pinned Go checker's `clearableMap` for the caches
at each active mapper depth. Version 23 keeps that table, removes the
unused methods on `PackedMap` and updates a symbol table's length, entry
and filter in one match when the representation stays the same. Only
growth needs a second match. The intermediate build had unused methods
and two Clippy findings. Version 23 addresses both.

The active table uses a generation per slot. It compares the whole key,
including any alias information. Unaliased keys use the type ID. The table
spreads keys when probing and grows at three quarters full. A clear changes
the generation. A wrap clears all slots before generation one can be used
again. Each stack depth now retains its largest buffer. This can cost more
memory after unusually large instantiations. The integration case exercises
updates, growth, reuse and misses on stale entries. The Rust module forbids
unsafe code. It still stores graph handles whose validity depends on the
checker.

The table compares each variant to the original with four measured
single-checker pairs per project. Each screen overlapped other work.
Absolute timings and memory use from these screens are excluded. The
median instruction result improved in the second screen. Its magnitude
should be checked against the complete run below.

| Project | Instructions (21) | Instructions (22) |
| --- | ---: | ---: |
| webpack | -1.41% | -1.69% |
| mui-docs | -0.13% | -0.28% |
| Compiler | -2.59% | -2.87% |
| t3code-server | -0.53% | -1.32% |
| mikro-orm | +0.73% | -0.32% |
| nuxt | +1.78% | -0.56% |
| typeorm | -4.80% | -3.08% |
| opencode-core | +0.24% | -2.02% |

### Active mapper cache comparison

The comparison between version 23 and the original used one warmup, four
pairs for instructions and ten pairs for wall time and peak RSS. All outputs
and statuses matched. Instruction counts fell on 21 projects, memory on 19
and elapsed time on eight. Median elapsed time increased by 0.85% and
the order-balanced median increased by 0.42%. In the diagnostic workload
the changes were −1.87% instructions, −33.16% peak RSS and −3.71% elapsed.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.06 → 68.69 (-3.33%) | 1877.1 → 1847.3 (-1.58%) | 1021.9 → 1025.5 (+0.35%) | Match |
| xstate-main | 5.28 → 5.20 (-1.47%) | 222.9 → 215.9 (-3.14%) | 115.9 → 116.6 (+0.66%) | Match |
| webpack | 9.09 → 8.93 (-1.68%) | 442.2 → 432.5 (-2.20%) | 149.2 → 152.1 (+1.94%) | Match |
| mui-docs | 32.85 → 32.72 (-0.40%) | 1418.7 → 1397.8 (-1.48%) | 1049.3 → 1065.2 (+1.51%) | Match |
| Compiler | 1.47 → 1.43 (-2.86%) | 73.7 → 73.7 (-0.04%) | 62.2 → 61.0 (-1.97%) | Match |
| Compiler-Unions | 2.51 → 2.49 (-0.70%) | 78.5 → 78.6 (+0.08%) | 90.4 → 90.0 (-0.44%) | Match |
| cal-diy | 27.60 → 26.73 (-3.14%) | 1542.8 → 1512.2 (-1.98%) | 673.8 → 662.8 (-1.63%) | Match |
| formbricks-web | 36.13 → 35.14 (-2.73%) | 1711.9 → 1684.8 (-1.58%) | 711.4 → 732.4 (+2.95%) | Match |
| supabase-studio | 39.63 → 38.70 (-2.35%) | 1420.7 → 1396.8 (-1.68%) | 763.4 → 746.0 (-2.28%) | Match |
| t3code-server | 30.39 → 29.97 (-1.36%) | 1418.2 → 1401.6 (-1.17%) | 647.7 → 643.6 (-0.62%) | Match |
| mikro-orm | 36.82 → 36.96 (+0.39%) | 1425.1 → 1435.0 (+0.69%) | 565.1 → 579.0 (+2.47%) | Match |
| next-packages-next | 15.08 → 14.95 (-0.89%) | 576.6 → 560.2 (-2.83%) | 227.9 → 230.3 (+1.04%) | Match |
| next-root | 16.51 → 16.35 (-1.01%) | 438.0 → 423.8 (-3.25%) | 391.2 → 390.2 (-0.26%) | Match |
| storybook | 8.48 → 8.38 (-1.18%) | 423.2 → 409.6 (-3.20%) | 168.5 → 171.3 (+1.65%) | Match |
| nuxt | 8.64 → 8.55 (-1.00%) | 427.0 → 410.6 (-3.84%) | 185.1 → 192.4 (+3.93%) | Match |
| playwright | 6.43 → 6.33 (-1.58%) | 409.4 → 398.4 (-2.67%) | 124.3 → 121.9 (-1.97%) | Match |
| drizzle-orm | 1.48 → 1.44 (-2.48%) | 93.2 → 90.3 (-3.04%) | 44.2 → 44.6 (+1.04%) | Match |
| typeorm | 6.71 → 6.61 (-1.39%) | 226.3 → 226.7 (+0.21%) | 168.6 → 174.8 (+3.68%) | Match |
| date-fns | 2.85 → 2.58 (-9.63%) | 132.4 → 130.7 (-1.28%) | 133.1 → 116.3 (-12.58%) | Match |
| opencode-core | 21.69 → 21.58 (-0.50%) | 1598.8 → 1592.5 (-0.39%) | 779.7 → 790.5 (+1.39%) | Match |
| lobehub | 154.55 → 153.68 (-0.56%) | 5725.9 → 5675.1 (-0.89%) | 3842.3 → 4184.2 (+8.90%) | Match |
| sentry | 73.77 → 72.61 (-1.57%) | 1911.3 → 1881.3 (-1.57%) | 1093.0 → 1099.6 (+0.61%) | Match |

For each increase I repeated the relevant checker mode in twelve fresh
pairs, reversing the starting order. The increase in instructions on
mikro-orm and the three peak memory increases did not repeat. The median
elapsed change on lobehub went from +8.90% to −3.17%. The six blocks for
mikro-orm and nuxt were consistently slower.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | — | -1.87% | -0.31% | -0.12% | 3/6 |
| xstate-main | — | -3.18% | -0.16% | -0.63% | 2/6 |
| webpack | — | -2.41% | +0.25% | +0.90% | 4/6 |
| mui-docs | — | -1.09% | -0.53% | -1.04% | 2/6 |
| Compiler-Unions | — | -0.41% | -2.22% | -1.69% | 2/6 |
| formbricks-web | — | -1.74% | +0.65% | +0.01% | 3/6 |
| mikro-orm | -0.34% | -0.90% | +4.20% | +4.71% | 6/6 |
| next-packages-next | — | -2.58% | -0.25% | +0.49% | 3/6 |
| storybook | — | -3.32% | +0.21% | -0.46% | 2/6 |
| nuxt | — | -3.24% | +3.23% | +3.72% | 6/6 |
| drizzle-orm | — | -2.89% | -1.75% | -0.41% | 3/6 |
| typeorm | — | -0.02% | +2.08% | +0.56% | 4/6 |
| opencode-core | — | -0.46% | +4.29% | +1.39% | 3/6 |
| lobehub | — | -0.80% | -3.17% | -3.09% | 1/6 |
| sentry | — | -1.77% | +0.20% | +0.37% | 3/6 |

### Compact type IDs and signature storage

Version 24 keeps the generation table for keys fitting in a 32-bit ID.
A 24-byte entry becomes 12 bytes on compressed 64-bit builds. Wider keys
use a separate packed hash table allocated on first insertion. Selection
uses all the key bits. An aliased instantiation hashing to a small number
still has Go's key identity. Both tables clear at the same points. Only
the ID table uses a generation. The integration case interleaves both key
sizes, grows both tables and checks stale entries after clearing.

A conditional type with up to four arguments builds its lookup list on
the stack. A mapper that needs to retain the list takes a copy. Larger
temporary lists still come from the checker pool. A signature and its
mapper now share the same immutable slice of newly cloned type parameters.
This slice remains distinct from the original signature's. An unchanged
list of parameter symbols can be borrowed until the new signature takes
its copy. Version 25 uses the equivalent `if let` expression for selecting
the stack buffer, following strict Clippy.

The full comparison against the original used version 25. Each checker
mode had one warmup pair. There were four single-checker pairs and ten
default-checker pairs. Peak RSS fell on all 22 projects. Instructions
fell on 20 and elapsed time on ten. Median time rose 0.66%. The median
across projects with the candidate first was −1.29%, compared to +2.32%
with the candidate second. Balancing opposite orders gave −0.11%. Only
vscode was slower in all five blocks. The diagnostic run had ten pairs in
each mode. Status codes and diagnostic hashes matched throughout.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.10 → 69.63 (-2.08%) | 1878.1 → 1856.0 (-1.17%) | 1023.8 → 1034.8 (+1.08%) | Match |
| xstate-main | 5.29 → 5.21 (-1.38%) | 223.3 → 216.4 (-3.12%) | 115.7 → 116.6 (+0.77%) | Match |
| webpack | 9.09 → 8.93 (-1.67%) | 440.7 → 431.8 (-2.02%) | 146.3 → 149.8 (+2.34%) | Match |
| mui-docs | 32.95 → 33.18 (+0.71%) | 1422.5 → 1401.4 (-1.48%) | 1048.9 → 1041.4 (-0.71%) | Match |
| Compiler | 1.47 → 1.43 (-2.78%) | 73.8 → 73.7 (-0.11%) | 59.5 → 61.4 (+3.19%) | Match |
| Compiler-Unions | 2.51 → 2.49 (-0.75%) | 78.8 → 78.5 (-0.35%) | 90.4 → 89.2 (-1.39%) | Match |
| cal-diy | 27.31 → 27.02 (-1.07%) | 1535.4 → 1519.6 (-1.03%) | 650.9 → 663.8 (+1.99%) | Match |
| formbricks-web | 36.18 → 35.32 (-2.38%) | 1714.4 → 1677.2 (-2.17%) | 735.5 → 718.7 (-2.29%) | Match |
| supabase-studio | 39.59 → 39.61 (+0.06%) | 1425.5 → 1397.6 (-1.96%) | 738.8 → 735.1 (-0.50%) | Match |
| t3code-server | 30.07 → 29.84 (-0.79%) | 1414.7 → 1399.3 (-1.09%) | 616.9 → 623.0 (+0.99%) | Match |
| mikro-orm | 36.92 → 36.66 (-0.69%) | 1443.5 → 1429.8 (-0.95%) | 571.3 → 574.4 (+0.54%) | Match |
| next-packages-next | 15.06 → 14.94 (-0.80%) | 579.1 → 563.9 (-2.63%) | 227.7 → 229.6 (+0.86%) | Match |
| next-root | 16.78 → 16.50 (-1.66%) | 436.4 → 422.6 (-3.17%) | 389.6 → 382.1 (-1.92%) | Match |
| storybook | 8.48 → 8.38 (-1.19%) | 425.8 → 410.5 (-3.58%) | 166.9 → 166.1 (-0.42%) | Match |
| nuxt | 8.64 → 8.55 (-1.00%) | 428.1 → 408.8 (-4.51%) | 189.1 → 192.0 (+1.50%) | Match |
| playwright | 6.43 → 6.34 (-1.53%) | 411.0 → 395.3 (-3.83%) | 126.2 → 125.9 (-0.23%) | Match |
| drizzle-orm | 1.47 → 1.44 (-2.53%) | 93.1 → 90.3 (-2.99%) | 44.1 → 44.0 (-0.27%) | Match |
| typeorm | 6.69 → 6.59 (-1.39%) | 226.5 → 226.2 (-0.15%) | 169.4 → 172.6 (+1.89%) | Match |
| date-fns | 2.85 → 2.59 (-9.35%) | 133.2 → 130.9 (-1.74%) | 133.9 → 113.3 (-15.40%) | Match |
| opencode-core | 21.65 → 21.57 (-0.39%) | 1598.6 → 1592.7 (-0.37%) | 785.0 → 822.5 (+4.77%) | Match |
| lobehub | 154.59 → 153.86 (-0.47%) | 5735.2 → 5668.9 (-1.16%) | 3944.3 → 3888.4 (-1.42%) | Match |
| sentry | 73.24 → 72.53 (-0.96%) | 1916.7 → 1883.4 (-1.74%) | 1100.7 → 1111.5 (+0.98%) | Match |
| diagnostics | 1.37 → 1.34 (-1.88%) | 103.1 → 68.6 (-33.45%) | 33.4 → 32.8 (-1.66%) | Match |

### Checker scopes, shared state and recursion

Version 26 removes a further 14 sites. It carries forward the compact
mapper cache, then changes four independent representations.

1. A visitor used to keep a mutable pointer to the current checker.
   Unwinding past the visitor could skip the code that cleared the pointer.
   The visitor now uses [scoped thread-local keys](https://docs.rs/scoped-tls-hkt/latest/scoped_tls_hkt/)
   for the slot and the exclusive loan. During a callback the mutable key is
   unavailable until a nested loan begins. Only the innermost slot is usable.
   Leaving a scope restores both keys, including on unwind. This adds
   `scoped-tls-hkt` 0.1.5. The library uses unsafe code internally.
2. The optional shared graph previously put a borrowed overlay pointer in
   thread-local storage and copied generic values through two integer words.
   [Padding can be uninitialized](https://doc.rust-lang.org/std/mem/union.MaybeUninit.html#method.as_bytes).
   A value now stays in a typed address map selected by its Rust type. An
   overlay belongs to its checker. Scope guards on each thread identify weak
   references by sequence number. A late drop cannot close an unrelated
   scope. A forgotten guard cannot retain a retired checker. The existing
   dirty bitmap lets clean reads bypass the overlay. A dirty lookup or frozen
   write upgrades a weak reference and locks a per-checker mutex. The normal
   catalog configuration compiles out this feature. It does not measure that
   locking cost. Frozen writes now require a sendable static value. The lazy
   member list retains an arena handle to its descriptor.
3. Union and intersection tails use separate typed variants. A signature's
   no-predicate flag is independent of its optional tail. No accessor
   reconstructs a tail pointer from an integer or casts the common part
   back to a larger allocation. Compressed 64-bit payloads remain 24 bytes
   for unions and intersections and 48 bytes for signatures. With plain
   64-bit pointers these sizes grow from 24 to 32 and 64 to 72 bytes.
   On 32-bit targets they grow from 16 to 20 and 44 to 48 bytes.
4. Each pooled relater keeps its original handle for callbacks. The
   recursion stack holds a typed identity or an intersection target.
   The walk computes constituent identities only until the first match
   so resolution uses Go's instantiation budget. The three relater modules
   and the visitor data module forbid unsafe code.

For the shared graph, `OwnedCell::get` now observes a write by the active
checker. Before this change, the writer updated the overlay but the reader
always saw the seed. Operations that access the underlying `Cell` directly
still bypass the overlay. The isolated case uses a frozen arena region and
two checkers. It covers a padded value containing a reference, a stored
zero, scope nesting, out-of-order drops, explicit exit and owner destruction.
The overlay protects the storage of the fields. It cannot keep the objects
referenced by arbitrary copied graph handles alive.

### Typed overlay and recursion comparison

The original commit and version 26 used the same toolchain, full debug
symbols and no stripping. The 22 public projects ran on the same Apple M3 Max
after the release build and correctness suites finished. A warmup pair per
checker mode preceded four single-checker pairs and ten default-checker
pairs. Run order alternated. The table uses the change between medians.
The last row is a separate diagnostic workload with ten pairs in each mode.
Every exit status and diagnostic hash agreed within its comparison.

All 22 projects retired fewer single-checker instructions. Twenty used less
peak RSS. Twelve finished sooner. At the catalog median the changes were
−1.10%, −1.71% and −0.17%. Elapsed time was sensitive to the run order.
With the candidate first the median was −1.53%, with the candidate second
it was +2.30%. The median after balancing orders was +0.37%. The timing
results do not establish a catalog speedup.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.19 → 69.59 (-0.85%) | 1882.9 → 1850.6 (-1.72%) | 914.0 → 917.4 (+0.38%) | Match |
| xstate-main | 5.28 → 5.21 (-1.39%) | 223.1 → 215.8 (-3.28%) | 116.7 → 116.3 (-0.30%) | Match |
| webpack | 9.08 → 8.93 (-1.68%) | 443.3 → 430.7 (-2.85%) | 138.6 → 143.7 (+3.63%) | Match |
| mui-docs | 33.43 → 32.77 (-1.97%) | 1422.2 → 1400.0 (-1.56%) | 1060.5 → 1038.6 (-2.06%) | Match |
| Compiler | 1.47 → 1.42 (-2.90%) | 73.7 → 73.8 (+0.11%) | 60.8 → 60.4 (-0.76%) | Match |
| Compiler-Unions | 2.51 → 2.49 (-0.69%) | 78.8 → 78.6 (-0.26%) | 91.2 → 89.8 (-1.48%) | Match |
| cal-diy | 26.96 → 26.68 (-1.07%) | 1541.4 → 1515.9 (-1.65%) | 623.4 → 622.3 (-0.17%) | Match |
| formbricks-web | 35.58 → 35.10 (-1.35%) | 1713.8 → 1678.6 (-2.05%) | 698.8 → 695.1 (-0.53%) | Match |
| supabase-studio | 39.92 → 38.78 (-2.86%) | 1419.3 → 1395.1 (-1.70%) | 730.5 → 729.2 (-0.18%) | Match |
| t3code-server | 30.05 → 29.81 (-0.77%) | 1413.8 → 1394.0 (-1.40%) | 598.2 → 598.9 (+0.12%) | Match |
| mikro-orm | 36.75 → 36.64 (-0.29%) | 1432.3 → 1420.2 (-0.84%) | 563.8 → 565.2 (+0.24%) | Match |
| next-packages-next | 15.06 → 14.94 (-0.86%) | 578.8 → 563.5 (-2.65%) | 234.5 → 230.5 (-1.71%) | Match |
| next-root | 16.46 → 16.31 (-0.87%) | 436.5 → 423.7 (-2.95%) | 396.0 → 392.8 (-0.79%) | Match |
| storybook | 8.47 → 8.37 (-1.14%) | 425.1 → 409.9 (-3.58%) | 166.7 → 168.5 (+1.13%) | Match |
| nuxt | 8.63 → 8.55 (-0.99%) | 426.5 → 407.8 (-4.39%) | 186.3 → 190.7 (+2.38%) | Match |
| playwright | 6.43 → 6.33 (-1.61%) | 405.6 → 394.1 (-2.81%) | 123.9 → 122.5 (-1.12%) | Match |
| drizzle-orm | 1.47 → 1.43 (-2.53%) | 93.1 → 90.3 (-2.95%) | 45.6 → 45.1 (-1.15%) | Match |
| typeorm | 6.69 → 6.60 (-1.43%) | 226.2 → 226.2 (+0.01%) | 170.8 → 173.2 (+1.44%) | Match |
| date-fns | 2.85 → 2.54 (-11.02%) | 133.2 → 131.1 (-1.56%) | 137.0 → 114.9 (-16.14%) | Match |
| opencode-core | 21.68 → 21.58 (-0.45%) | 1598.2 → 1583.9 (-0.90%) | 780.5 → 787.6 (+0.92%) | Match |
| lobehub | 154.61 → 153.73 (-0.57%) | 5731.1 → 5666.5 (-1.13%) | 3807.6 → 4150.0 (+8.99%) | Match |
| sentry | 73.18 → 72.60 (-0.79%) | 1914.9 → 1879.9 (-1.82%) | 1098.2 → 1107.2 (+0.82%) | Match |
| diagnostics | 1.37 → 1.34 (-1.86%) | 104.3 → 69.3 (-33.60%) | 34.4 → 33.1 (-3.86%) | Match |

#### Repeating increases in version 26

I repeated every checker mode with a higher median in twelve new pairs,
reversing the starting order. The two memory increases on Compiler and
typeorm repeated. The timing increase on webpack reversed. The increase on
lobehub declined from +8.99% to +3.72%. Storybook and sentry took longer
in all six balanced blocks on repeat.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | — | -1.66% | +0.12% | +0.27% | 5/6 |
| webpack | — | -2.74% | -3.07% | -1.60% | 1/6 |
| Compiler | — | +0.15% | +0.30% | +0.40% | 4/6 |
| t3code-server | — | -1.65% | -0.56% | +0.12% | 3/6 |
| mikro-orm | — | -0.42% | -0.96% | -0.33% | 2/6 |
| storybook | — | -3.76% | +1.58% | +0.81% | 6/6 |
| nuxt | — | -3.85% | +1.62% | +1.24% | 4/6 |
| typeorm | — | +0.32% | -0.13% | +0.87% | 4/6 |
| opencode-core | — | -0.99% | +0.94% | +1.25% | 4/6 |
| lobehub | — | -0.99% | +3.72% | +3.12% | 5/6 |
| sentry | — | -1.89% | +1.94% | +1.51% | 6/6 |

Another group covers increases visible only after balancing opposite
orders in the initial comparison. The three higher instruction estimates
disappeared. Different rows for the same project cover different checker
modes. A dash means that mode was omitted from this group.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| xstate-main | — | -3.23% | -0.03% | +1.35% | 4/6 |
| cal-diy | — | -1.71% | +1.23% | +0.28% | 4/6 |
| supabase-studio | — | -1.67% | -1.63% | -2.39% | 2/6 |
| next-root | -0.99% | -3.52% | +0.43% | -0.30% | 3/6 |
| storybook | -1.13% | — | — | — | — |
| typeorm | -1.37% | — | — | — | — |

#### Forty-pair comparison of version 26

The next comparison used forty new default-checker pairs per project.
I included vscode, mikro-orm, nuxt, webpack, storybook, typeorm and
Compiler to investigate the earlier increases. I also included every
other project with an increase in either ordinary or order-balanced
memory or time in the twelve-pair runs. None of the 1,148 executions,
including warmups, changed the output or exit status.

Each range below runs from the sixth through the fifteenth ordered
changes among twenty opposite-order blocks. Values are percentages
against the original. The ranges describe variation within each selected
workload. Adjacent blocks can be correlated. These are not simultaneous
confidence bounds for the catalog.

| Project | Peak RSS | Balanced RSS | RSS range | Elapsed | Balanced elapsed | Elapsed range | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| vscode | -1.66% | -1.60% | -1.88% to -1.23% | +0.07% | -0.23% | -1.81% to +0.54% | 10/20 |
| xstate-main | -3.28% | -3.34% | -3.70% to -3.14% | +0.43% | +0.38% | +0.12% to +1.22% | 17/20 |
| webpack | -1.99% | -2.12% | -2.41% to -1.66% | +0.12% | +0.96% | -1.79% to +2.59% | 12/20 |
| Compiler | +0.16% | +0.11% | +0.04% to +0.22% | +0.76% | -0.36% | -2.45% to +3.31% | 8/20 |
| cal-diy | -1.47% | -1.74% | -2.52% to -1.21% | +0.18% | +0.37% | -1.49% to +2.67% | 11/20 |
| t3code-server | -1.33% | -1.42% | -1.77% to -1.04% | +0.06% | +0.33% | +0.19% to +0.85% | 15/20 |
| mikro-orm | -0.53% | -1.01% | -1.23% to -0.57% | +0.42% | +0.45% | +0.01% to +1.58% | 15/20 |
| next-root | -3.26% | -3.26% | -3.99% to -2.66% | +0.48% | +0.31% | -0.99% to +0.84% | 11/20 |
| storybook | -3.83% | -3.77% | -3.90% to -3.53% | -0.27% | -0.56% | -2.31% to -0.02% | 5/20 |
| nuxt | -4.12% | -4.08% | -4.46% to -3.63% | +0.99% | +0.38% | -2.89% to +1.08% | 12/20 |
| typeorm | -0.09% | -0.08% | -0.31% to +0.07% | +1.82% | +0.74% | -0.24% to +1.40% | 13/20 |
| opencode-core | -0.92% | -0.86% | -1.10% to -0.59% | +0.63% | -0.01% | -0.66% to +1.69% | 9/20 |
| lobehub | -1.15% | -1.16% | -1.26% to -0.98% | -1.24% | +0.98% | -3.82% to +3.55% | 13/20 |
| sentry | -1.67% | -1.71% | -1.91% to -1.58% | +0.85% | +0.56% | -0.23% to +3.88% | 14/20 |

The earlier +8.99% on lobehub became −1.24% using the ordinary median
and +0.98% using balanced blocks. The range spans both directions.
The elapsed ranges for xstate-main, t3code-server and mikro-orm stayed
above zero. The balanced changes were +0.38%, +0.33% and +0.45%. The
ordinary elapsed change on typeorm was +1.82%, with a range spanning
zero. Its peak RSS fell slightly. The only positive memory range was
on Compiler, with +0.16% by ordinary medians and +0.11% after balancing.

The working tree retains the typed state and the ownership fixes.
Version 9 has better catalog medians for instructions and peak memory
against its own paired baseline, with 86 more inventoried sites. The
two runs used different pairs and do not measure the cost of any single
change. Version 26 has not passed the no-regression requirement.

### Checking the new boundaries

The reference was TypeScript 7.1.2 at
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7` in a separate checkout. The
standard checkout was at a different commit. Using the dev compiler and runner,
the compiler and conformance suites covered 15,854 variants. In version 21 one compiler
case, `relationComplexitySharedCheckOrder(checkorder=default)`, reached
the 120-second timeout while both release builds were running. Both variants
of that fixture passed every baseline in a separate one-worker run in 37.1
seconds total with a 360-second limit. Versions 23 and 24 passed the complete
suite with that limit and four workers. Version 25 repeated all 15,854
variants with three workers and a 420-second limit. All three runs had zero
new mismatches, timeouts or crashes. The same three known differences for
`regexInvalidUtf8WithUnicodeFlag` remain.

Version 24 ran the following suites before the single expression change
for Clippy. The Go fourslash harness passed
4,243 cases with 408 skips. All 260 regression runs and 168 CLI cases passed,
including the memory limiter and watcher cases.

The selected integration suites passed 346 cases with one ignored in the
default configuration. Both plain pointers and the shared graph passed 162
cases each. The compiler, execution, incremental and virtual filesystem
suites passed 272 cases including 83 compiler cases also in the first group.

Version 25 also passed formatting, the source audit, strict all-target
Clippy, the dev CLI and test runner build, the all-feature check and a
`wasm32-wasip1` check. Nine compile-fail checks covered borrowing after
store destruction, borrowing
through growth, sharing non-thread-safe slices or static wrappers, constructing
a mapper from a stack context, recycling a context externally, leaking a
snapshot reference and accessing the raw symbol key or adjacent payload.
The corresponding valid example compiled.

With plain pointers on version 24, Miri passed ten focused checker cases
and six AST cases including cache reuse, snapshot retention, zero-sized
records, list identity and
symbol-table transitions. Leak checks were disabled. Miri warned about
integer-to-pointer conversions in the arena and packed data access. These
checks cover neither the compressed address space nor all aliasing violations.
A plain-pointer build also caught a potentially unaligned borrow of a packed
handle. The working tree copies the handle to a local before reading the name.
The version 17 compressed binary predates this source adjustment. The version
18 binary and the plain-pointer suites include it.

Version 26 passed the same 15,854 compiler and conformance variants
with four workers and a 420-second timeout, including the same three known
differences. A separate run set `TSRS_DEEP_NESTED=shadow` and covered
172 compiler and conformance variants matching
`recursive|Recursive|deeplyNested|relationComplexity|circularType|intersectionType`.
At the point of each cached recursion walk this also checked the result
against a fresh traversal. Both runs compared all baselines. The pinned
Go fourslash harness passed 4,243 cases with 408 skips.

In version 26 the default AST, checker, compiler, core and parser suites
passed 349 cases. The same suites without the parser passed 330 cases
with plain pointers and 337 with the shared graph. One case was ignored
per configuration. The frozen overlay test passed with both features
enabled together. Execution, incremental and virtual filesystem tests
passed another 189 cases. All 260 regression runs and 168 CLI cases passed,
including instantiation budget parity with Go. The dev build, formatting, source checks, strict
all-target Clippy, all-feature checks and Wasm check passed.

The positive compile check still passed. All thirteen invalid cases
failed as expected. The four new cases tried to leak a checker from a
visitor, move an overlay guard to another thread, store a non-sendable
pointer in an overlay and access the private overlay lookup. Miri passed
twelve focused checker cases with plain pointers, including the new
signature and union tests, with leak detection disabled and two provenance
warnings.

## Scope of the alternatives

The broader patch introduces the checked graph representations described below. A second
series starts at the same original commit and separates ownership changes from that
representation change. First it changes owners and leases, then the node header, then
individual pointer fields, worker reuse, symbol hashing, loader borrowing, the macOS file lookup,
deferred assignment and the checker and symbol changes above. The two series are alternative source
patches. Each applies independently to the original commit.

The repository's source inventory counts unsafe sites and lifetime escapes, including
configuration-specific implementations. The source check excludes generated
files. It counts 96 platform and library boundary sites, 54 allocator sites,
seven ownership sites and four logic sites in version 77. These counts
measure neither execution frequency nor the soundness of a safe interface.

| Inventory | Original | Deferred assignment | Version 77 | Broader migration |
| --- | ---: | ---: | ---: | ---: |
| Core | 147 | 147 | 64 | 43 |
| AST | 45 | 45 | 2 | 0 |
| Checker | 74 | 73 | 0 | 0 |
| Compiler | 49 | 4 | 0 | 2 |
| Command execution | 24 | 6 | 6 | 6 |
| Language service | 12 | 0 | 0 | 0 |
| API | 6 | 0 | 0 | 0 |
| Project | 6 | 0 | 0 | 0 |
| Incremental | 4 | 0 | 0 | 0 |
| **Entire repository** | **466** | **370** | **161** | **140** |
| Manual Send and Sync implementations | 29 | 24 | 15 | 4 |

In the narrower version the compiler and service hold strong owners while callers use a
program. The checker host holds shared program data and a separate empty pool, breaking
a cycle back to the live checkers. The pool refers back through a weak owner. Shared API
leases keep the requested source version alive. This fixes specific ownership boundaries.
It still cannot tie an arbitrary copied graph handle to an owner. Both versions need more
work before a safe Rust memory model can be claimed.

### Rust interfaces in the narrower series

`new_program` now returns `Result<Arc<Program>, ContextError>`. Keep the returned
owner for as long as the program is in use. The last release replaces the old manual
program-freeing calls. `CheckerHandle<'_>` borrows its pool and returns the checker
on drop. Semantic type flags are read through `Type::flags()`. Runtime diagnostic
messages use shared ownership. The API, API codec, incremental build, language
service, LSP, project, parser, binder, checker and compiler crates forbid unsafe code at the crate root.

The working tree now ties `P::get(&self) -> &T` to the handle borrow.
Generated AST payload accessors now borrow the node. Arena slices and
some internal projections still return static references. AST headers
and their adjacent payloads still share an allocation. Access requires the original allocation to be live.
An unregistered or reclaimed region cannot be distinguished from a live
region by inspecting a copied handle.

### Next boundary to convert

The [codec](../crates/tsrs_api_codec/src/index.rs) checks wire indices and
owner identity before returning a view. This prevents a view outliving its
table. The ordinary and mapped file caches now return lease-bound views.
Printing and file-owned symbol queries keep their leases while resolving
indices internally. Root ID lookups and custom host resolution now borrow
the program. Other source lookups and host inputs still use graph handles.
The compiler still needs source-owned node and child indices throughout
the parser and generated traversals. During speculation the parser must keep
new IDs private until publication. Version replacement must invalidate old
IDs before reuse. The checker needs a corresponding distinction between
checker-local IDs and IDs in its frozen prefix.

Once those boundaries hold, remove the remaining AST payload casts and
static projections. Mapper reuse already keeps the records initialized. Until then, the checked API
and synchronized fields solve only part of the lifetime problem.

### An isolated ownership prototype

I built a second representation for the ordinary child graph. Its source and
replay driver are in `snapshot_replay/` in the study archive. The prototype uses
only safe standard Rust for storage. The adapter still requires the existing
tsrs parser. No production request uses this representation.

A file owns its source text, an immutable record array and an immutable array of
child indices. Each record has a kind, two byte offsets, a parent and a cumulative
child count. The preceding count determines the beginning of the child slice.
A local child link is four bytes. Each public node view borrows the file.
The [compiler rejects a reference to data owned by a returning function](https://doc.rust-lang.org/error_codes/E0515.html).
The negative example tried to return the root as a static view and failed with
E0515. A copyable token can leave the file but must supply a matching version
and a nonzero index within the node array to access it again.

The replay ran on 776 Webpack files. Before releasing each parser region, the
driver compared kind, parent and ordered children for every reachable record.
It then traversed the table after region release, with only a request retaining
the file. The replay visited 1,064,057 nodes and 1,063,281 child links. The
1,064,033 source ranges were valid UTF-8 byte slices. The other 24 were synthetic.
It rejected a foreign version, an old version of the same file, invalid indices,
an invalid edge and a range that splits a character. The weak reference expired
after the last request released its file.

Records occupied 20 bytes each and edges four, or 25,534,264 bytes together.
This excludes the text, file owners, allocator slack, construction map and
temporary arrays. The prototype has no kind-specific payloads, modifiers,
binder state or checker caches. This figure cannot be compared to the full AST
or used to predict RSS. The prototype uses process-local versions and cannot
validate tokens across a restart. It copies a completed parse, so it does
not solve speculative parsing or eliminate the original allocations.

## Broader migration

### Design choices

The [Rust compiler memory guide](https://rustc-dev-guide.rust-lang.org/memory.html) and
[typed-arena's cycle example](https://docs.rs/typed-arena/latest/typed_arena/#safe-cycles)
illustrate why references can work inside a graph that shares a lifetime. A tsrs session
can retain one version of a file while replacing its checker and continuing a build. Each
of those objects needs its own owner. Treating the whole session as a single lifetime
would prevent reclaiming obsolete versions.

The checker uses the [versioned slot pattern](https://docs.rs/slotmap/latest/slotmap/#performance-characteristics-and-implementation-details)
for temporary mappers and inference records. The representation reserves six bits of a
local ID for its generation. Retiring an exhausted slot avoids wrapping the generation.
Seed publication uses [`Arc::get_mut`](https://doc.rust-lang.org/std/sync/struct.Arc.html#method.get_mut)
to exclude weak and strong aliases in a single check.

### What owns the data

| Data | Owner and access |
| --- | --- |
| Node payloads | The AST generator emits a Rust enum. Small payloads are inline and larger payloads use a typed handle. The variant selects the data, including for nodes whose syntax kind is shared by several payloads. |
| Identifiers and lists | A parser interns identifier text for one parse. A rollback removes entries added after the mark. Eager and deferred lists use explicit variants. A deferred list publishes its result through a once cell. |
| Symbols | A symbol table stores up to two entries inline, then uses a linear buffer or an indexed vector. Readers borrow through a checked guard. A lookup returns the matching entry and its index together. Layout snapshots copy only live entries and rebuild an oversized index. |
| Checker records | The checker owns link pages, relations, mapper and inference pools, and resolver maps. Link IDs select records without holding a borrow across recursive growth. A mapper owns its source and target arrays. Temporary slots carry a generation and retire on exhaustion. Forks accept only live IDs from the copied prefix. A foreign ID is rejected before mutation. |
| Programs and snapshots | Shared owners keep the program, its data and build results alive. A checker checkout returns the checker on drop. A watch snapshot retains its diagnostic storage across updates. A one-shot build can keep just final locations and rendered diagnostics. |
| API nodes | The source file and its registered region stay live through an active index table. A cache holds a weak owner. Reopening requires a live owner and the original file. Wire handles include the file version and a local index. |
| Requests | The request retains its checker pool until its results can be discarded. Interrupted checks detach the request before discarding the checker. Snapshot publication and close use one lock. A resolver request holds the loader regions through response serialization. Dropping a build registration removes its resolver context even on unwind. |
| Content mapping | A project owns its mapper slice and shares it with the host. The host indexes weak project leases. Dropping the final project handle releases its lease even on unwind. |
| Emit | A worker transforms, prints and writes its file. A transform owns the entry visitor. Recursive callbacks use weak references. Builder links and trackers are worker-owned. The printer borrows source-map inputs for its session. |
| Allocation | A thread-bound guard selects the current arena. Nested scratch and diagnostic routes pin their destinations independently of guard drop order. Active allocations require exclusive ownership. Registered destructors must be transferable to the thread releasing the region. |
| Speculation | A single-use checkpoint can rewind only in the same scope, chunk and epoch, in reverse nesting order. Pinning an allocation or registering a destructor invalidates earlier checkpoints. |
| Optional shared graph | Publishing the seed requires exclusive ownership, including the absence of weak references. Each checker has typed overlay maps. Page protection remains platform-specific. |

The compressed node record is 32 bytes, including up to two inline handles. The previous
24-byte header had a variable payload after it. The new layout is 48 bytes with 64-bit plain
pointers. Compressed handles and mapper edges inside the store each take four bytes. An external mapper
or inference ID includes a four-byte owner and takes eight bytes.

#### Rust API changes

Rust consumers need to adapt to the ownership changes. `new_program` returns
`Result<Arc<Program>, ContextError>`. Share a program with `Arc::clone` and let the last
owner release it. The manual program-freeing functions and `SharedProgramData` are gone.
`CheckerHandle<'_>` borrows its pool. Node payload projections now return borrowed
`NodeData<'_>` views. Import `NodeHandle` for the handle-based visitor methods.
A single symbol declaration is returned inline in a `SymbolDeclarations` view. Use its iterator or borrow its slice. Type flags are read through `Type::flags()` and fixed when the type is allocated.
Borrow with `P::get(&self) -> &T`. A reference derived from a temporary handle now fails to
compile if it would outlive that handle. Keep a local binding or borrow the stored handle.
Only allocation creates new graph handles. The public `P::from_static`, generic `alloc<T>`,
arbitrary pointer casts, unpacking and individual block recycling are gone. The source-file
projection borrows the node, and the lazy-list and modifier-list APIs now use typed handles.
Resolution, content mapper and diagnostic callers also need to adapt to shared mapper slices,
borrowed configuration, owned runtime messages and typed diagnostic metadata.
The CLI baseline and serialized API compatibility checks cover behavior separately.

#### Comparing local record layouts

A size study traversed the ordinary child edges of all 776 JavaScript files in Webpack's `lib`
directory. It counted each reachable node once per file and measured the Rust payload sizes
selected by `NodeData`. For 1,064,057 nodes, the current node records plus separate payloads
account for 43,278,760 bytes. Two estimates keep the kind, tag, marker, flags, text range, parent
and ID and give each node a four-byte local payload index, making the header 28 bytes.

| Layout | Estimated record storage | Difference from current |
| --- | ---: | ---: |
| One typed slice per nonempty variant per file, 24-byte directory entry | 43,614,584 B | +0.78% |
| One word pool per file, payload sizes rounded to four bytes, 16-byte slice descriptor | 42,896,080 B | −0.88% |

All three estimates exclude allocator slack, text and its separate descriptors, out-of-line lists,
binding and checker records. Some literals now store their text descriptor separately, so these
record totals cannot be used alone to compare the two revisions.
They assume exact capacities and exclude the work of translating all edges and decoding pooled
payloads. Neither number measures RSS or compiler speed. A typed directory was smaller on only 66
files. The current implementation keeps the enum and direct access to small typed records.

### Safety boundary

The source inventory went from 466 to 140 unsafe sites and lifetime escapes. Manual
`Send` and `Sync` implementations fell from 29 to four, all in the macOS filesystem watcher.
The AST, parser, binder, checker, transformers, declarations, printer, incremental builds,
project system, language service, LSP, API and API codec now forbid unsafe code in their crate roots.
This checks the code in those crates. It cannot establish the soundness of their dependencies.

- `P<T>` still implements `Copy`. Compressed lookup derives a reference from the reserved
  address range. Plain handles still contain a static reference internally. The lifetime
  of a handle borrow does not prove that a region still exists. Arena strings and slices
  can still escape as static references. Rewind also relies on the parser pinning any
  allocation that escapes speculation. The allocator still uses raw memory for initialization and release.
- The AST, binder and checker type graph still contain these handles. A source version does not
  yet own all node records and edges in immutable, checked local tables. Binding and lazy work
  can still update fields through shared references. The API index lease does not track an
  individual legacy handle copied out of it.
- FFI remains in address reservation, seed protection, memory accounting, timers, filesystem
  watches and transports. Thread arenas intentionally persist for the process.

#### What still prevents safe region reclamation

A caller can allocate a handle in a region, copy the handle out of the scope and drop the
last region owner. A later call to `get` on the copy still type-checks. Checking whether
the region exists at the start of `get` would leave a race with the last owner dropping
before the returned reference is used. Keeping an owner in every edge would introduce
cycles between children and parents.

The remaining graph needs an explicit owner at lookup. For a source version, one immutable
table would own node records, list ranges and text. Local IDs inside that table need no
owner field. At a boundary such as an API request, the file version and the local index
must travel together, and the request must retain the source version. A lookup can then
borrow the table and return a view whose lifetime cannot exceed that borrow. Binder results
need a separate owner so that reusing the parsed table cannot modify a prior program.
Checker types and signatures require the same treatment for edges crossing checker forks.

Removing the legacy path requires converting those readers and writers together, including
generated visitors and public Rust callers. A complete conversion should remove the graph
handle's unconditional `Deref`, eliminate arena-backed static return values and enforce
rollback through an exclusive borrow or a generation change. The existing poison and
Miri runs exercise selected paths and cannot prove these properties.

#### Regressions covered during migration

The signature cache used a checker-local sequence number. Two live programs could assign the
same number to different signatures, hiding a type guard after a negative lookup. The cache
now uses signature identity. Tests also exercise sibling checker forks allocating the same
slot in parallel histories, a request outliving its last program, and a mapper lease unwinding
without an explicit close. Object mappers stay in a sparse checker table, keeping compressed
type records at 40 bytes despite the owner checks.

A fork could accept a new ID from the parent if the slot was vacant at the time of the
fork. A vacant slot now has generation zero. Only the allocating store's free list knows
the next live generation. The regression test tries to insert a later parent ID into the
fork and checks that the object map remains unchanged.

Array mapper constructors borrow their inputs, so callers can pass stack arrays and slices
of local vectors. The mapper stores two or three pairs inline. Larger lists and temporary mappers
use one owned buffer. Removing the sources on recycle returns a temporary's target buffer to the checker. A deferred mapper
owns its sources. Constraint callbacks share an immutable slice of type parameters.
These changes remove the dependency on the source arrays' lifetimes. The type handles in
the arrays still depend on the graph region.

A delayed module resolution request could keep the resolver after a program build released
the loader regions holding its cache. A regression test retains the resolver across both
completion and unwind. It checks that the regions live through the request and are released
after the final resolver drops in a single-threaded build. A parallel loader may also have a
pending cleanup job.

### Follow-up experiments

An Instruments Time Profiler comparison of the original compiler and the initial migration
used the same single-threaded VS Code check on both release binaries. Atomic loads, type projections, symbol lookups and thread-local arena selection
were prominent in the added samples. Sampling includes inlined code. The samples identify where
to experiment and cannot by themselves quantify a speedup.

These experiments address costs introduced by this migration. They revisit the representation
of the new records independently of earlier measurements on the original allocator.

- The checker gives a union its boolean and declared-enum bits before publishing it. The regular
  object constructor receives the original flags. This removes an atomic read from every
  `Type::flags()` call while leaving lazy object flags synchronized. The baseline for the
  three writes is the pinned Go checker's `getUnionTypeFromSortedList`,
  `getDeclaredTypeOfEnum` and `getRegularTypeOfObjectLiteral`.
- The table guard uses [AtomicRefCell](https://docs.rs/atomic_refcell/latest/atomic_refcell/).
  A conflicting borrow fails immediately. The optional protected seed keeps the borrow counter
  off the read-only pages. The allocation path uses a
  [constant-initialized thread-local](https://doc.rust-lang.org/std/macro.thread_local.html)
  for the thread arena and a flag indicating when a scope stack needs to be consulted.
  Only the thread arena has a persistent reference in that slot.
- A debug allocation census on single-threaded Webpack found 57,674 retained non-temporary
  two-pair mappers and 17,890 three-pair mappers. Their buffers held 1,352,144 bytes of handles
  before allocator rounding. These payloads now fit in the existing 32-byte compressed list
  record. Temporary buffers keep their capacity for reuse. This follows the
  [Rust Performance Book's guidance on allocation frequency](https://nnethercote.github.io/perf-book/heap-allocations.html).
- Value-symbol links were the largest individual link store at 11,273,984 bytes of capacity
  including its index. A compressed value record went from 20 to 16 bytes. Larger checker
  IDs use the full owner in the extended record. The slot generation and owner checks still
  apply. The same [record size analysis](https://nnethercote.github.io/perf-book/type-sizes.html)
  reduced signatures from 48 to 40 bytes and type aliases from 16 to 8. These figures
  describe layouts or requested capacity and do not predict peak RSS.

#### Implications for a safe graph

[Typed indices](https://docs.rs/la-arena/latest/la_arena/struct.Arena.html) let an owning
table move its allocation and keep edges small. An index alone cannot select the
correct version of a file. A [stable-dereference collection](https://docs.rs/elsa/latest/elsa/vec/struct.FrozenVec.html)
can keep references valid during growth, but it still requires the caller to borrow the
collection. Neither design can make the existing ownerless handle safe by changing its
internal encoding. The [Rust compiler's parallelism guide](https://rustc-dev-guide.rust-lang.org/parallel-rustc.html)
describes worker-local allocation. For tsrs the natural boundary is the checker checkout.
Keeping mutable caches there and joining immutable source records through a borrowed owner
would avoid synchronizing every cache read.

A practical first conversion would put new syntax into a version-owned vector and store
child ranges into a second vector of local IDs. A local ID can use
[`Option<NonZeroU32>`](https://doc.rust-lang.org/std/option/index.html#representation)
in four bytes. The owner validates the range and supplies the borrow for each view.
A new version gets a fresh owner. Parser speculation can truncate both vectors under
exclusive access before publishing any IDs. A retained external ID needs an explicit version
check. Checking an index against the length is insufficient after a rollback and reuse.

Other approaches address different parts of the problem.

- [Generative lifetime brands](https://docs.rs/generativity/latest/generativity/) can stop
  local IDs crossing between two active stores. Long-lived service handles still need
  runtime identity and a lease when a request resumes.
- [GhostCell](https://docs.rs/ghost-cell/latest/ghost_cell/) can give a worker exclusive
  mutation through a token. A token does not keep an arena alive. A single exclusive token
  shared across the program would serialize parallel updates.
- [self_cell](https://docs.rs/self_cell/latest/self_cell/) can bind one dependent object
  to the owner it borrows. A checker can refer to many files with independent replacement
  schedules, and source snapshots can outlive a checker. The design needs explicit edges
  between those owners even if one file uses a self-referential wrapper internally.

The acceptance check for each conversion should include dropping an old version while a
request uses its snapshot, rejecting a foreign or recycled ID, and comparing the complete
diagnostic output. Check the same catalog before moving another graph component.

### Verification

The separate reference checkout was verified at `715a8bf8d11b6ffac48be74167ea8caefa09e7a7`,
the TypeScript pin in `Cargo.toml`. The dev runner covered 15,854 compiler and conformance
variants with all baseline kinds enabled. There were no unexpected differences, crashes or
timeouts. All 260 default and fast regression invocations passed. The three known output
differences for `regexInvalidUtf8WithUnicodeFlag` remain. The Go fourslash harness exercised
4,243 groups against the Rust language server with 408 skipped and zero failures.

Across 20 integration suites, 1,615 distinct cases passed after focused reruns and eight
were ignored. During concurrent builds the merged-interface API case exceeded its
30-second limit. It passed alone in 2.65 seconds. Two stale-reference configuration cases
timed out waiting for the watcher to start and the macOS package-install case missed a
cycle. All three passed serially with unchanged timeouts.

The generator reproduced the checked-in AST. Formatting, warnings-denied Clippy, source lint,
the all-targets check with all features and the WASI target check passed.

With `TSRS_ARENA_POISON=1`, 236 AST, checker, compiler, incremental, printer and transformer
cases passed. The core, AST, checker and compiler suites also passed 344 cases with plain pointers and 351
with the shared graph. The protected-seed test runs in a child process. Miri ran the plain-pointer arena, link
store and frozen-cell checks. Seventeen checks passed under Miri. The child-process RSS test is ignored under Miri and runs natively. Miri used
`-Zmiri-ignore-leaks` because thread arenas retain allocations until process exit. The previous
negative test exercised an individual block-freeing operation that no longer exists.

## Measurements

The initial migration increased the median project’s instruction count by 21.15%, peak
RSS by 19.60% and elapsed time by 18.33%. The first optimization pass on seven projects
reduced median instruction overhead on those seven from 20.36% to 15.54%, and peak RSS
overhead from 20.60% to 15.33%. The second pass included fixed type flags, fewer mapper
buffers, smaller literal records and fewer writes during parsing.

The optimized broader migration showed **+17.16% instructions, +13.05% peak RSS and
+17.44% elapsed time**. All 22 projects still used more memory and retired more instructions.
This fails the no-regression requirement. All diagnostics and exit codes matched.

### Method

The machine was an Apple M3 Max with 14 cores and 36 GB of memory. Each build used
`cargo build --locked --offline --release -p tsrs_cli --config profile.release.debug=true --config profile.release.strip=false`.
All 22 public projects used the revisions from `bench/projects.json`. The command was
`TSRS_FAST=1 tsrs -p <config> --noEmit --incremental false --pretty false`.
Instruction counts use `--singleThreaded`. Peak RSS and elapsed time use the default
checker count. The measurements use macOS `/usr/bin/time -l` counters and a monotonic clock
around the entire process, including startup.

The original compiler at `9cb24ea7c20d`, the broader migration and an ownership-first
experiment ran once to warm up and then three times in rotating order for each workload and
checker count. The tables show medians. Percent changes use unrounded values. The catalog
summary takes the median of the per-project ratios. A diagnostic match requires equal exit
status and matching hashes of diagnostic codes, locations, messages and continuation lines
as extracted by `tools/ci/compare_diagnostics.mjs`. Synthetic diagnostic runs use six
measured rotations for the three-way comparison. Later experiments used alternating pairs.

[Interleaving benchmark repetitions](https://google.github.io/benchmark/user_guide.html#random-interleaving)
helps limit drift. Here order alternates deterministically so opposite orders can also
be paired. Selective follow-ups check the direction of a change. They are kept separate
from the 22-project comparison. With only one build per variant the runs measure process
variation on this machine. They cannot measure code-layout variation between builds or
prove equivalence on other machines. See [Kalibera and Jones on sources of benchmark
variation](https://kar.kent.ac.uk/33611/). No threshold is used to suppress increases.

### Optimized broader migration

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.08 → 82.01 (+15.39%) | 1883.7 → 2225.6 (+18.15%) | 909.5 → 1131.5 (+24.40%) | Match |
| xstate-main | 5.28 → 6.43 (+21.76%) | 224.2 → 254.7 (+13.61%) | 115.9 → 133.9 (+15.57%) | Match |
| webpack | 9.08 → 10.43 (+14.93%) | 441.3 → 507.8 (+15.09%) | 136.0 → 180.0 (+32.34%) | Match |
| mui-docs | 32.81 → 37.52 (+14.35%) | 1422.1 → 1523.3 (+7.11%) | 980.8 → 1430.1 (+45.81%) | Match |
| Compiler | 1.47 → 1.66 (+12.64%) | 73.9 → 82.6 (+11.83%) | 60.8 → 69.9 (+14.83%) | Match |
| Compiler-Unions | 2.51 → 2.90 (+15.64%) | 78.3 → 87.7 (+11.97%) | 85.7 → 102.0 (+19.07%) | Match |
| cal-diy | 27.01 → 32.31 (+19.63%) | 1532.9 → 1732.0 (+12.99%) | 634.6 → 739.2 (+16.48%) | Match |
| formbricks-web | 36.52 → 43.46 (+19.01%) | 1717.5 → 1912.8 (+11.37%) | 701.6 → 916.2 (+30.59%) | Match |
| supabase-studio | 40.25 → 45.71 (+13.57%) | 1418.5 → 1590.6 (+12.13%) | 749.8 → 868.0 (+15.77%) | Match |
| t3code-server | 30.31 → 36.32 (+19.82%) | 1421.9 → 1657.7 (+16.58%) | 599.7 → 767.9 (+28.06%) | Match |
| mikro-orm | 36.96 → 46.78 (+26.59%) | 1425.8 → 1638.7 (+14.93%) | 559.3 → 749.1 (+33.92%) | Match |
| next-packages-next | 15.09 → 17.83 (+18.13%) | 581.0 → 657.2 (+13.11%) | 231.7 → 272.1 (+17.40%) | Match |
| next-root | 16.48 → 18.65 (+13.18%) | 443.8 → 509.9 (+14.89%) | 391.9 → 411.7 (+5.06%) | Match |
| storybook | 8.48 → 10.15 (+19.66%) | 426.7 → 473.5 (+10.98%) | 170.2 → 194.9 (+14.55%) | Match |
| nuxt | 8.64 → 10.08 (+16.68%) | 426.6 → 479.3 (+12.37%) | 189.9 → 213.4 (+12.39%) | Match |
| playwright | 6.43 → 7.73 (+20.25%) | 408.3 → 464.6 (+13.79%) | 119.4 → 150.0 (+25.59%) | Match |
| drizzle-orm | 1.48 → 1.65 (+11.87%) | 93.1 → 98.8 (+6.09%) | 44.7 → 45.8 (+2.36%) | Match |
| typeorm | 6.70 → 7.45 (+11.12%) | 226.9 → 252.3 (+11.16%) | 169.6 → 178.9 (+5.51%) | Match |
| date-fns | 2.86 → 3.12 (+9.38%) | 132.8 → 142.4 (+7.30%) | 133.3 → 138.7 (+4.02%) | Match |
| opencode-core | 21.68 → 25.50 (+17.65%) | 1598.1 → 1897.5 (+18.74%) | 791.3 → 1082.9 (+36.85%) | Match |
| lobehub | 154.63 → 187.39 (+21.18%) | 5726.0 → 6589.5 (+15.08%) | 3814.2 → 4937.7 (+29.45%) | Match |
| sentry | 72.62 → 85.69 (+18.01%) | 1903.2 → 2157.3 (+13.35%) | 1105.2 → 1298.4 (+17.48%) | Match |

### Ownership-first experiment

This experiment separates program, snapshot, request and diagnostic ownership from the
replacement of the graph. It also moves type flags to construction, eliminates a second
union scan and avoids redundant parser writes. It retains the original unchecked node
and type payloads, field sharing, arenas and mapper storage. Its unsafe-site inventory is
371, with 24 manual Send/Sync implementations, compared with 466 and 29 originally.
It passed the same 15,854 compiler variants and 260 regression invocations.

Median instructions fell by 0.35% and peak RSS fell by 0.17%. Elapsed time rose by 1.89%
and was higher on 20 of 22 projects. Even with less work per check, this version does
not meet the requirement either.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.08 → 70.86 (-0.30%) | 1883.7 → 1874.6 (-0.48%) | 909.5 → 933.5 (+2.64%) | Match |
| xstate-main | 5.28 → 5.27 (-0.29%) | 224.2 → 223.9 (-0.11%) | 115.9 → 118.1 (+1.91%) | Match |
| webpack | 9.08 → 9.06 (-0.23%) | 441.3 → 436.8 (-1.01%) | 136.0 → 140.9 (+3.59%) | Match |
| mui-docs | 32.81 → 32.80 (-0.03%) | 1422.1 → 1419.9 (-0.16%) | 980.8 → 1051.4 (+7.20%) | Match |
| Compiler | 1.47 → 1.46 (-0.36%) | 73.9 → 73.8 (-0.06%) | 60.8 → 61.7 (+1.39%) | Match |
| Compiler-Unions | 2.51 → 2.50 (-0.22%) | 78.3 → 78.9 (+0.68%) | 85.7 → 95.1 (+10.98%) | Match |
| cal-diy | 27.01 → 26.90 (-0.40%) | 1532.9 → 1556.2 (+1.52%) | 634.6 → 640.1 (+0.86%) | Match |
| formbricks-web | 36.52 → 35.52 (-2.72%) | 1717.5 → 1701.8 (-0.92%) | 701.6 → 708.5 (+0.99%) | Match |
| supabase-studio | 40.25 → 39.51 (-1.83%) | 1418.5 → 1433.5 (+1.05%) | 749.8 → 757.0 (+0.96%) | Match |
| t3code-server | 30.31 → 29.97 (-1.11%) | 1421.9 → 1413.7 (-0.58%) | 599.7 → 617.0 (+2.89%) | Match |
| mikro-orm | 36.96 → 36.72 (-0.63%) | 1425.8 → 1428.9 (+0.21%) | 559.3 → 568.9 (+1.70%) | Match |
| next-packages-next | 15.09 → 15.04 (-0.34%) | 581.0 → 573.5 (-1.30%) | 231.7 → 231.7 (-0.00%) | Match |
| next-root | 16.48 → 17.60 (+6.78%) | 443.8 → 436.8 (-1.57%) | 391.9 → 399.2 (+1.87%) | Match |
| storybook | 8.48 → 8.44 (-0.45%) | 426.7 → 424.6 (-0.49%) | 170.2 → 170.0 (-0.08%) | Match |
| nuxt | 8.64 → 8.60 (-0.41%) | 426.6 → 421.9 (-1.09%) | 189.9 → 191.8 (+1.01%) | Match |
| playwright | 6.43 → 6.40 (-0.42%) | 408.3 → 409.8 (+0.35%) | 119.4 → 125.5 (+5.14%) | Match |
| drizzle-orm | 1.48 → 1.47 (-0.88%) | 93.1 → 92.9 (-0.20%) | 44.7 → 46.5 (+4.00%) | Match |
| typeorm | 6.70 → 6.70 (-0.08%) | 226.9 → 226.5 (-0.17%) | 169.6 → 174.4 (+2.85%) | Match |
| date-fns | 2.86 → 2.84 (-0.47%) | 132.8 → 133.3 (+0.43%) | 133.3 → 133.9 (+0.48%) | Match |
| opencode-core | 21.68 → 21.63 (-0.21%) | 1598.1 → 1592.6 (-0.34%) | 791.3 → 800.2 (+1.13%) | Match |
| lobehub | 154.63 → 154.41 (-0.14%) | 5726.0 → 5727.8 (+0.03%) | 3814.2 → 4158.3 (+9.02%) | Match |
| sentry | 72.62 → 72.57 (-0.07%) | 1903.2 → 1911.5 (+0.44%) | 1105.2 → 1216.6 (+10.08%) | Match |

A separate two-binary comparison repeated three projects for nine more alternating pairs
each. The `next-root` single-threaded instruction range was 16.44–17.42 billion for the
original and 16.42–17.57 billion for the ownership experiment. Both occasionally took a
higher-cost path. The medians in that repeat were −0.16% instructions, +0.31% peak RSS
and +2.70% elapsed time. Webpack changed by −0.22%, −0.29% and +0.56% respectively.
Compiler-Unions changed by −0.26%, +0.20% and −2.17%. Its initial +10.98% elapsed-time
difference did not reproduce. These separate repeats are excluded from the catalog table.

### Typed-header experiment

This version builds on the ownership-first experiment. With compressed pointers the eight-byte
node header word fits an optional four-byte parent handle, a two-byte syntax kind, a one-byte
payload tag and one byte of flags. Reading these fields no longer requires casting masked
integers to enums or decoding a packed parent. The complete node header stays 24 bytes.
The plain-pointer configuration still uses the old packed header. A data tag still selects
the adjacent payload using the original unchecked allocation layout in both configurations.

A resolved member record takes 24 bytes with compressed pointers, down from 32. Without
construct signatures or index information, all entries are call signatures and the length
is enough. Other records store the split point and index information in a typed extension.
This removes a tagged pointer decode. Five service and printer indexes now use one
on-demand allocation per file. A file using any index pays for the whole group.

At this earlier stage the source inventory reported 370 unsafe sites and 24 manual Send/Sync implementations.
The inventory counts the plain-pointer implementation even on platforms that select the
typed header. This is a narrower migration. It still uses the original graph lifetime
contract, unchecked release-mode symbol borrows, packed slices, mapper pointers and
type payload projections. It cannot be described as a safe Rust memory model.

Both compiler suites ran all 15,854 variants with the same three known differences.
All 260 regression invocations passed. The language-service harness passed 4,243 groups
with 408 skipped. The AST, parser, checker and compiler suites passed 157 cases together,
and the AST, checker and compiler suites passed 144 in each of the plain-pointer and
shared-graph configurations. The API, codec, content-mapping and project suites passed
475 cases with two ignored. Strict Clippy, source lint, formatting, all-feature compilation
and WASI checks passed. A checked shared-graph run initially faulted when a symbol-table
read updated the borrow count on a protected page. The counter now lives outside that
page in this configuration. The protected-seed and checked-cell tests passed on rerun.

The table below compares this version directly against the original build with one warmup
and three alternating pairs for single-threaded instructions. There were nine alternating
pairs for default-checker RSS and elapsed time. These are fresh runs with their own
baseline medians.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.08 → 69.48 (-2.25%) | 1878.0 → 1861.5 (-0.88%) | 876.7 → 874.2 (-0.29%) | Match |
| xstate-main | 5.28 → 5.22 (-1.17%) | 222.9 → 221.4 (-0.67%) | 115.7 → 116.5 (+0.71%) | Match |
| webpack | 9.08 → 8.94 (-1.46%) | 440.1 → 439.8 (-0.07%) | 138.1 → 139.8 (+1.25%) | Match |
| mui-docs | 33.92 → 33.53 (-1.15%) | 1421.4 → 1406.1 (-1.08%) | 1034.3 → 1048.6 (+1.38%) | Match |
| Compiler | 1.47 → 1.44 (-1.96%) | 73.7 → 73.5 (-0.25%) | 60.9 → 60.6 (-0.44%) | Match |
| Compiler-Unions | 2.51 → 2.48 (-1.02%) | 78.7 → 78.6 (-0.14%) | 90.6 → 90.2 (-0.42%) | Match |
| cal-diy | 26.95 → 26.71 (-0.90%) | 1543.3 → 1528.5 (-0.96%) | 631.2 → 636.9 (+0.90%) | Match |
| formbricks-web | 35.82 → 36.11 (+0.83%) | 1716.8 → 1705.0 (-0.69%) | 712.7 → 708.8 (-0.54%) | Match |
| supabase-studio | 39.51 → 39.13 (-0.98%) | 1425.4 → 1415.3 (-0.71%) | 751.5 → 763.3 (+1.56%) | Match |
| t3code-server | 30.38 → 29.71 (-2.23%) | 1417.5 → 1406.8 (-0.76%) | 629.6 → 626.1 (-0.55%) | Match |
| mikro-orm | 36.75 → 36.57 (-0.50%) | 1445.1 → 1439.0 (-0.43%) | 579.0 → 582.4 (+0.58%) | Match |
| next-packages-next | 15.07 → 14.90 (-1.13%) | 575.8 → 571.8 (-0.69%) | 230.5 → 233.7 (+1.36%) | Match |
| next-root | 16.47 → 16.30 (-1.03%) | 434.8 → 434.0 (-0.19%) | 396.4 → 380.7 (-3.96%) | Match |
| storybook | 8.48 → 8.37 (-1.33%) | 422.4 → 421.6 (-0.19%) | 170.1 → 167.6 (-1.47%) | Match |
| nuxt | 8.64 → 8.52 (-1.34%) | 428.1 → 422.9 (-1.21%) | 187.5 → 191.8 (+2.30%) | Match |
| playwright | 6.43 → 6.34 (-1.47%) | 405.2 → 404.3 (-0.22%) | 125.6 → 124.2 (-1.13%) | Match |
| drizzle-orm | 1.47 → 1.44 (-1.98%) | 93.0 → 92.8 (-0.13%) | 46.3 → 44.9 (-2.95%) | Match |
| typeorm | 6.69 → 6.61 (-1.23%) | 226.2 → 225.2 (-0.46%) | 171.8 → 167.8 (-2.35%) | Match |
| date-fns | 2.86 → 2.81 (-1.53%) | 133.0 → 132.6 (-0.33%) | 135.0 → 136.4 (+1.03%) | Match |
| opencode-core | 21.68 → 21.82 (+0.68%) | 1600.8 → 1586.2 (-0.91%) | 810.7 → 819.0 (+1.02%) | Match |
| lobehub | 154.62 → 153.59 (-0.66%) | 5747.0 → 5689.5 (-1.00%) | 4059.7 → 4098.5 (+0.95%) | Match |
| sentry | 72.62 → 72.14 (-0.67%) | 1911.9 → 1899.0 (-0.68%) | 1250.8 → 1264.1 (+1.06%) | Match |

Instructions fell by 1.16% at the median, with lower counts on 20 projects. Peak RSS
fell by 0.68%, with lower medians on all 22. Elapsed time rose by 0.65%. Twelve projects
had higher elapsed medians.

Run order mattered. Across the same 22 projects the median of the paired wall ratios was
−1.39% with the candidate first and +2.79% with it second. As a cross-check, combine each
adjacent pair of opposite orders using the geometric mean of the two candidate-to-original
ratios. Take the median of those blocks for each project, then the median across projects.
For odd run counts this drops the unmatched last pair from this cross-check only. The
balanced elapsed result was +0.67%.

#### Targeted repeat

These are 12 more pairs per checker mode that had any positive median. Default mode
measured both RSS and wall time. A dash means the mode was skipped. The first three
columns are the same ratios of independent medians as above. The last two use the six
balanced blocks. The repeat starts with the opposite order from the initial sample.
Neither instruction increase persisted. Seven elapsed medians remained higher. For
mui-docs every balanced block was slower. The repeat diagnostics matched throughout.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| xstate-main | — | -0.78% | +1.07% | +0.60% | 4/6 |
| webpack | — | -0.44% | +1.74% | +1.69% | 4/6 |
| mui-docs | — | -0.73% | +2.52% | +2.76% | 6/6 |
| cal-diy | — | -1.32% | +2.60% | +4.36% | 5/6 |
| formbricks-web | -1.26% | — | — | — | — |
| supabase-studio | — | -0.63% | -0.24% | -0.85% | 2/6 |
| mikro-orm | — | -0.89% | +0.90% | +1.07% | 4/6 |
| next-packages-next | — | -0.99% | -0.57% | +0.43% | 3/6 |
| nuxt | — | -0.69% | +0.08% | -0.40% | 3/6 |
| date-fns | — | +0.22% | +1.68% | +1.75% | 4/6 |
| opencode-core | -0.62% | -0.93% | -0.46% | -2.52% | 2/6 |
| lobehub | — | -1.20% | -1.19% | -1.39% | 2/6 |
| sentry | — | -0.79% | -0.24% | +0.34% | 3/6 |

### Typed links and checker cleanup

This experiment extends the typed header. Compressed graph handles change the available
space compared with the earlier packing experiments in [mem-small.md](mem-small.md).
Two four-byte handles fit in one word, which makes these changes possible.

- The syntax kind and payload tag are immutable. Changing the parent writes just that link.
- A compressed parser identifier stores the file index and byte length independently of
  its flow link. A normal read no longer follows a flow pointer to look up the source.
  A 20-bit index keeps the existing registration limit. Lengths 1–4,095 use the 12 high
  bits. Empty, longer, escaped and synthetic names carry a direct string slice after
  the identifier. The uncommon allocation therefore grows by eight bytes on this machine.
  A fixed-end source token still rejects a moved end through 131,071 bytes. Longer or
  non-source text retains the old movable behavior. A test caught a copied slice above
  the packed string limit. The final representation preserves the original pointer.
- Removing the redundant file index from the compressed flow record leaves space for
  two independent typed predecessor handles. Reading the list no longer interprets flags
  as a pointer tag. The record remains 16 bytes. The plain-pointer layout still needs the
  index and a packed link. It remains 24 bytes on 64-bit systems.
- A compressed type now stores its symbol and alias directly, removing one allocation
  when an alias is installed. The header remains 24 bytes with alignment eight for mapper
  tags on 64-bit systems. The plain-pointer build keeps the original tagged word.
- The final program owner can release independent checkers on existing idle workers
  and join before releasing inputs. It creates no workers for cleanup. Single-threaded,
  region-backed, shared, recycled and poisoned pools retain serial destruction. Cleanup
  on a Rayon worker also stays serial because [Rayon can run other tasks on a waiting
  worker](https://docs.rs/rayon/latest/rayon/struct.ThreadPool.html#method.install).
  Moving the checkers still relies on the pre-existing manual thread-safety contract
  of `PooledChecker`.

The inventory still counts 370 sites, including the plain-pointer fallbacks. The original
source registry, unchecked arena handles and typed payload projections remain. The combined
experiment cannot attribute a measured change to any one optimization.

The final source matched a clean application of the patch to `9cb24ea7c20d`. Against
the pinned reference, the 15,854 compiler variants had the same three documented
differences. All 260 default and fast regression invocations passed. The language-service
harness passed 4,243 groups and skipped 408. The default AST, parser, checker and compiler
suites passed 160 cases. The plain-pointer and shared-graph suites passed 147 each without
the parser. API, codec, project and content-mapper suites passed 475 with two ignored.
Formatting, warnings-denied Clippy, source checks, all-feature compilation and WASI passed.
Focused Clippy also passed in plain-pointer mode.

There was one warmup per binary and mode, then four pairs for instructions and ten
for memory and elapsed time. Each mode split both run orders equally. The diagnostic
workload used ten pairs in each mode.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.66 → 69.03 (-2.31%) | 1882.8 → 1867.5 (-0.81%) | 1028.3 → 1025.6 (-0.26%) | Match |
| xstate-main | 5.28 → 5.19 (-1.72%) | 222.5 → 220.7 (-0.81%) | 117.4 → 116.9 (-0.43%) | Match |
| webpack | 9.08 → 8.84 (-2.69%) | 442.3 → 438.5 (-0.86%) | 147.2 → 146.3 (-0.60%) | Match |
| mui-docs | 32.82 → 33.16 (+1.04%) | 1420.1 → 1414.1 (-0.42%) | 1038.8 → 1036.0 (-0.27%) | Match |
| Compiler | 1.47 → 1.42 (-3.19%) | 73.6 → 73.6 (-0.11%) | 61.1 → 60.8 (-0.38%) | Match |
| Compiler-Unions | 2.51 → 2.47 (-1.48%) | 78.7 → 78.7 (+0.01%) | 91.0 → 89.0 (-2.22%) | Match |
| cal-diy | 26.99 → 27.04 (+0.19%) | 1547.5 → 1537.8 (-0.62%) | 642.5 → 640.6 (-0.30%) | Match |
| formbricks-web | 36.11 → 34.98 (-3.13%) | 1706.0 → 1698.4 (-0.45%) | 698.9 → 694.5 (-0.63%) | Match |
| supabase-studio | 39.62 → 39.29 (-0.85%) | 1424.6 → 1407.4 (-1.20%) | 750.1 → 731.6 (-2.46%) | Match |
| t3code-server | 30.05 → 29.53 (-1.73%) | 1417.1 → 1399.9 (-1.21%) | 615.0 → 608.0 (-1.14%) | Match |
| mikro-orm | 36.75 → 36.49 (-0.72%) | 1447.0 → 1425.1 (-1.52%) | 553.6 → 562.0 (+1.52%) | Match |
| next-packages-next | 15.06 → 14.96 (-0.67%) | 578.9 → 572.9 (-1.04%) | 233.7 → 230.1 (-1.53%) | Match |
| next-root | 16.45 → 16.17 (-1.69%) | 436.8 → 434.2 (-0.60%) | 403.7 → 392.6 (-2.74%) | Match |
| storybook | 8.48 → 8.34 (-1.68%) | 426.1 → 423.7 (-0.55%) | 169.5 → 168.7 (-0.52%) | Match |
| nuxt | 8.63 → 8.48 (-1.75%) | 427.2 → 422.5 (-1.09%) | 187.6 → 186.2 (-0.75%) | Match |
| playwright | 6.43 → 6.28 (-2.31%) | 402.7 → 404.9 (+0.55%) | 124.4 → 121.7 (-2.17%) | Match |
| drizzle-orm | 1.47 → 1.44 (-2.29%) | 93.1 → 92.9 (-0.14%) | 43.8 → 45.3 (+3.56%) | Match |
| typeorm | 6.69 → 6.56 (-2.05%) | 226.2 → 225.1 (-0.48%) | 167.4 → 171.1 (+2.20%) | Match |
| date-fns | 2.86 → 2.82 (-1.33%) | 133.1 → 132.8 (-0.21%) | 131.5 → 134.1 (+1.95%) | Match |
| opencode-core | 21.65 → 21.42 (-1.07%) | 1598.1 → 1595.6 (-0.16%) | 769.1 → 809.5 (+5.25%) | Match |
| lobehub | 154.59 → 153.18 (-0.91%) | 5727.7 → 5660.2 (-1.18%) | 3931.9 → 3920.8 (-0.28%) | Match |
| sentry | 73.74 → 72.09 (-2.24%) | 1916.8 → 1900.0 (-0.88%) | 1097.5 → 1097.5 (0.00%) | Match |

The median changes were −1.70% instructions, −0.61% peak RSS and −0.41% elapsed
time. The first two fell on 20 projects each. Elapsed time fell on 16, including
mui-docs, which had been slower in all six blocks of the prior repeat. Sentry's increase
was below 0.005% and rounds to zero. All outputs and statuses matched. The median of
balanced elapsed blocks was +0.22%. The two elapsed summaries disagree even on direction,
so this comparison does not establish a general speedup.

MUI docs took 32.78–32.82 billion instructions in three original runs and 34.00 billion
in the fourth. The candidate took 32.58–32.60 billion twice and 33.72 billion twice.
The corresponding Cal DIY ranges were 26.95–27.00 billion and 27.92 billion for the
original, and 26.56–26.64 billion and 27.45–27.53 billion for the candidate. Mixing
these two ranges in different proportions changed the median comparison. The tables
retain every measured run. These are [macOS process counters](https://github.com/apple-oss-distributions/xnu/blob/main/doc/observability/recount.md),
and the measurements alone do not identify the cause of the two ranges.

#### Repeat of increases with typed links

In 12 more pairs for each mode with any initial increase, MUI docs had a +2.05%
instruction median, with a paired median of −0.68% and increases in four pairs. Both
RSS increases persisted. Drizzle ORM and TypeORM were slower in five of six balanced
blocks each. Checks with the original build and the candidate produced equal diagnostic
hashes and exit status throughout.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| mui-docs | +2.05% | — | — | — | — |
| Compiler-Unions | — | +0.03% | +0.30% | -0.18% | 3/6 |
| cal-diy | -0.10% | — | — | — | — |
| mikro-orm | — | -0.77% | -0.03% | -1.33% | 1/6 |
| playwright | — | +0.37% | -0.46% | -0.79% | 2/6 |
| drizzle-orm | — | -0.13% | +0.69% | +1.08% | 5/6 |
| typeorm | — | -0.37% | +1.25% | +0.57% | 5/6 |
| date-fns | — | -0.36% | -0.22% | +0.50% | 3/6 |
| opencode-core | — | -1.17% | -1.74% | -1.21% | 1/6 |
| sentry | — | -0.62% | -0.26% | +0.04% | 4/6 |

### Sharing the parser pool in one-shot checks

The extra thread group became a useful target once ownership changed. The original
compiler submitted work through manually lifetime-extended callbacks. The ownership
experiment uses a joined Rayon broadcast and an idle pool on the driver. In a one-shot
check this can start a second full set of workers after parsing.

This version requests deep stacks when the parallel CLI initializes the full parser
pool for configuration loading on 64-bit platforms. It records the actual stack choice.
A pool already initialized with parser-only stacks cannot be reused for checking.
A full CLI pool reserves 512 MiB per stack instead of 256 MiB. This is virtual address
space. The change can increase address-space reservations on paths that never check,
even if resident memory falls. Smaller loader pools retain 256 MiB stacks.

The one-shot no-emit driver can borrow this pool for checker creation, checking and
joined release. Broadcast dispatches one job for each active checker and ignores any
surplus indices. The number of checkers, file assignment and diagnostic work are
unchanged. Only the registered compiler driver can enter the scope. Nested calls, small pools,
configurations with shared seeds, memory budgets, forced checker regions or memory reporting, and
threadless targets keep their existing paths. The scope closes on unwinding.

A CLI integration case checks the pinned shared-results fixture with two checkers
and parser widths one, two and four. This covers the dedicated fallback, the exact
width, and dispatch on a wider pool. The existing regression runner uses a single
thread, so those checks alone would not exercise this scheduling change.

The source archive has no Git identity, so the incremental compiler declines to reuse
build information. The CLI cases `default_emit::build_mode_builds_without_env` and
`free_leaf_files::warm_incremental_run_frees_the_leaves_it_checks` failed in that
environment. Both failures also reproduced on the unmodified archive. Both passed after
applying the identical source patch to a fresh local checkout at `9cb24ea7c20d`.
The release timing builds use identical source-archive conditions and disable
incremental compilation for the entire project catalog.

The compiler suites ran all 15,854 variants with the same three known differences.
All 260 regression invocations passed. The Go language-service harness reported 4,243
passes and 408 skips. The default AST, parser, checker and compiler suites passed 160
cases, with 147 each for the plain-pointer and shared-graph runs without the parser.
All 475 API, codec, project and content-mapper cases ran successfully with two other
cases ignored. Formatting, source checks, Clippy with warnings denied, all-feature
compilation and WASI passed. The Git checkout passed all 168 CLI integration cases.
A watch case that timed out under concurrent load in the archive also passed in that run.

The full catalog used four single-threaded pairs and ten default-checker pairs per
project, with one warmup in each mode. Peak RSS fell on all 22 projects and instructions
fell on 20. The median changes were −2.01% RSS, −1.82% instructions and +0.30% elapsed
time. The order-balanced elapsed median was −0.09%. The candidate ran faster in nine
projects by independent elapsed medians. Every exit status and diagnostic hash matched.
The separate 40-project diagnostic workload used ten pairs in each mode.

As a cross-check the same raw runs also record single-threaded wall time and parallel
instruction counts. Those changed by −0.81% and −1.28% respectively at the catalog
median. Parallel instruction medians were lower across all 22 projects. The wall time
criterion still concerns the default checker count.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.61 → 68.56 (-2.90%) | 1880.3 → 1843.1 (-1.98%) | 999.6 → 1000.1 (+0.05%) | Match |
| xstate-main | 5.29 → 5.22 (-1.21%) | 223.4 → 216.8 (-2.96%) | 116.5 → 114.8 (-1.45%) | Match |
| webpack | 9.08 → 8.84 (-2.66%) | 443.0 → 428.4 (-3.30%) | 150.8 → 146.4 (-2.94%) | Match |
| mui-docs | 32.87 → 32.58 (-0.90%) | 1422.0 → 1392.1 (-2.10%) | 1038.8 → 1041.8 (+0.28%) | Match |
| Compiler | 1.47 → 1.42 (-3.25%) | 73.6 → 73.6 (-0.04%) | 59.3 → 58.7 (-0.99%) | Match |
| Compiler-Unions | 2.51 → 2.47 (-1.48%) | 78.7 → 78.5 (-0.23%) | 89.2 → 90.3 (+1.21%) | Match |
| cal-diy | 27.14 → 26.60 (-2.02%) | 1544.4 → 1507.7 (-2.38%) | 641.7 → 645.2 (+0.55%) | Match |
| formbricks-web | 35.77 → 34.95 (-2.30%) | 1713.6 → 1678.8 (-2.03%) | 694.6 → 700.2 (+0.80%) | Match |
| supabase-studio | 40.05 → 38.86 (-2.96%) | 1418.4 → 1389.0 (-2.07%) | 749.3 → 749.1 (-0.03%) | Match |
| t3code-server | 30.05 → 29.41 (-2.13%) | 1412.4 → 1377.1 (-2.50%) | 611.8 → 615.0 (+0.52%) | Match |
| mikro-orm | 36.74 → 36.49 (-0.70%) | 1446.7 → 1425.0 (-1.50%) | 570.3 → 559.3 (-1.92%) | Match |
| next-packages-next | 15.07 → 14.77 (-1.98%) | 578.8 → 558.7 (-3.47%) | 231.3 → 226.2 (-2.19%) | Match |
| next-root | 16.46 → 16.50 (+0.26%) | 437.6 → 420.0 (-4.02%) | 389.8 → 388.7 (-0.29%) | Match |
| storybook | 8.47 → 8.54 (+0.83%) | 424.6 → 410.3 (-3.38%) | 166.1 → 167.4 (+0.80%) | Match |
| nuxt | 8.63 → 8.49 (-1.65%) | 424.8 → 408.0 (-3.97%) | 186.7 → 189.6 (+1.55%) | Match |
| playwright | 6.43 → 6.28 (-2.28%) | 404.6 → 396.9 (-1.88%) | 123.3 → 121.9 (-1.10%) | Match |
| drizzle-orm | 1.48 → 1.44 (-2.33%) | 93.1 → 92.8 (-0.32%) | 44.2 → 46.1 (+4.29%) | Match |
| typeorm | 6.69 → 6.55 (-2.04%) | 226.3 → 224.9 (-0.61%) | 171.4 → 171.9 (+0.33%) | Match |
| date-fns | 2.85 → 2.81 (-1.32%) | 133.1 → 132.4 (-0.52%) | 137.2 → 139.6 (+1.75%) | Match |
| opencode-core | 21.65 → 21.55 (-0.45%) | 1600.1 → 1581.6 (-1.15%) | 779.9 → 787.2 (+0.94%) | Match |
| lobehub | 154.59 → 152.88 (-1.10%) | 5724.4 → 5630.5 (-1.64%) | 4101.0 → 3832.6 (-6.55%) | Match |
| sentry | 73.19 → 72.81 (-0.53%) | 1913.0 → 1875.7 (-1.95%) | 1092.9 → 1105.7 (+1.17%) | Match |

#### Targeted repeat with shared workers

Twelve more pairs per affected mode reversed both instruction increases. The
elapsed-time median was higher on nine of the 13 repeated projects, including
+4.31% for Storybook and +3.16% for Drizzle ORM. The latter ran slower in all
five balanced initial blocks and five of six repeat blocks. Most RSS results
held. The Compiler-Unions repeat had a 0.15% higher RSS median after a 0.23%
drop in the initial comparison. The repeat matched exit codes and diagnostics.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | — | -1.99% | -0.08% | +0.01% | 3/6 |
| mui-docs | — | -1.56% | +2.44% | +1.32% | 4/6 |
| Compiler-Unions | — | +0.15% | -3.33% | -2.48% | 1/6 |
| cal-diy | — | -1.39% | +1.03% | +0.95% | 4/6 |
| formbricks-web | — | -1.79% | +0.28% | +0.85% | 4/6 |
| t3code-server | — | -2.72% | -1.72% | -1.61% | 1/6 |
| next-root | -1.75% | — | — | — | — |
| storybook | -1.69% | -3.12% | +4.31% | +3.90% | 4/6 |
| nuxt | — | -4.08% | -0.33% | +0.56% | 3/6 |
| drizzle-orm | — | -0.12% | +3.16% | +2.83% | 5/6 |
| typeorm | — | -0.50% | +1.08% | +0.34% | 5/6 |
| date-fns | — | -0.29% | +1.50% | +1.69% | 5/6 |
| opencode-core | — | -1.14% | +0.64% | -0.36% | 1/6 |
| sentry | — | -2.06% | +0.17% | +0.08% | 4/6 |

### Keeping the index hash with the symbol

A second Instruments comparison used the public MUI docs project, default checkers
and the same release settings. Time Profiler attributed 304 of 14,271 leaf samples
to `hash_name` in the original and 339 of 13,854 in the shared-worker variant.
Only four samples in the latter included the program destructor. These sample counts
motivated the next experiment. They do not estimate elapsed time or show which phase
was on the critical path.

The old entry fits a packed pointer, a proxy bit and an 18-bit fingerprint in eight
bytes. Growing the index requires reading and hashing the key text again. Compressed
handles make it possible to keep a typed four-byte symbol handle and 31 bits of hash
with the proxy bit. This revisits the rehash cost with a different layout. It keeps
the hash table's entry indices unchanged. There is no new masking or table-size limit
on those positions.

All index probes and rehashes use the same low 31 bits. Both name filters use only
bits in that range. Public `HashedName` still carries 32 bits. A fingerprint match
continues to require equal text. Replacing a symbol retains the original key and its
fingerprint. The plain-pointer implementation keeps the existing word and reads the
text for rehashing. The source inventory still counts that fallback.

The checker now sizes a newly allocated table for the base members and uses a single
insert-if-absent operation in the common case. It keeps existing values, allows a value
to replace an existing type-only entry in place, and skips private static identifiers.
An integration case exercises growth, aliases, cloning, filtering and deletion with
a long Unicode name. The preallocation can leave spare capacity when a base has many
private static members.

The cached-symbol version passed all 168 CLI cases in a Git checkout.
All 15,854 compiler variants ran with the same three known differences, and all 260
default and fast regression invocations passed. The pinned Go language-service harness
passed 4,243 groups and skipped 408. The focused suites passed 161 cases in default
mode including the parser and 148 each in shared-graph and plain-pointer mode without
the parser. The API, codec, project and content-mapper suites passed 475 with two ignored.
Formatting, source lint, Clippy with warnings denied, all-feature compilation and WASI
checks passed.

The catalog used the same four and ten pairs per mode as the worker comparison.
The diagnostic workload used ten pairs per mode.

The median project retired 2.04% fewer single-threaded instructions, used 2.08%
less peak RSS and finished 0.28% sooner with the default checker count. The median
of the order-balanced elapsed results was −0.27%. Instructions fell on 22 of 22
projects, RSS on 21 and elapsed time on 12. All diagnostic hashes and statuses
matched. This is the first build with all three catalog medians below the baseline
by both calculation methods. There were still increases on individual projects.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.11 → 68.87 (-1.77%) | 1881.3 → 1841.7 (-2.10%) | 995.8 → 978.9 (-1.70%) | Match |
| xstate-main | 5.28 → 5.18 (-2.00%) | 223.1 → 216.9 (-2.80%) | 116.7 → 115.7 (-0.88%) | Match |
| webpack | 9.08 → 8.82 (-2.92%) | 443.3 → 427.8 (-3.51%) | 140.9 → 144.0 (+2.21%) | Match |
| mui-docs | 33.31 → 32.25 (-3.20%) | 1423.0 → 1393.7 (-2.06%) | 1032.7 → 1030.3 (-0.23%) | Match |
| Compiler | 1.47 → 1.42 (-3.42%) | 73.7 → 73.6 (-0.11%) | 61.2 → 59.8 (-2.27%) | Match |
| Compiler-Unions | 2.51 → 2.46 (-1.69%) | 78.6 → 78.6 (+0.01%) | 88.1 → 87.1 (-1.11%) | Match |
| cal-diy | 27.00 → 26.48 (-1.94%) | 1548.5 → 1508.0 (-2.62%) | 621.7 → 633.4 (+1.88%) | Match |
| formbricks-web | 36.13 → 34.87 (-3.48%) | 1716.5 → 1675.5 (-2.39%) | 726.9 → 708.3 (-2.55%) | Match |
| supabase-studio | 39.91 → 38.82 (-2.72%) | 1419.6 → 1387.5 (-2.27%) | 754.0 → 760.0 (+0.80%) | Match |
| t3code-server | 30.05 → 29.51 (-1.82%) | 1418.9 → 1381.2 (-2.66%) | 654.3 → 638.1 (-2.48%) | Match |
| mikro-orm | 36.77 → 36.35 (-1.14%) | 1430.6 → 1413.2 (-1.21%) | 564.7 → 571.5 (+1.20%) | Match |
| next-packages-next | 15.38 → 14.93 (-2.93%) | 579.4 → 559.2 (-3.49%) | 230.6 → 231.2 (+0.26%) | Match |
| next-root | 16.47 → 16.14 (-1.98%) | 437.5 → 421.5 (-3.67%) | 387.5 → 388.9 (+0.37%) | Match |
| storybook | 8.47 → 8.30 (-2.07%) | 425.6 → 408.5 (-4.00%) | 168.5 → 166.5 (-1.18%) | Match |
| nuxt | 8.85 → 8.46 (-4.40%) | 426.4 → 411.9 (-3.40%) | 188.2 → 191.2 (+1.64%) | Match |
| playwright | 6.43 → 6.27 (-2.60%) | 401.9 → 394.9 (-1.76%) | 124.4 → 123.8 (-0.42%) | Match |
| drizzle-orm | 1.47 → 1.44 (-2.50%) | 93.1 → 92.9 (-0.18%) | 45.2 → 46.4 (+2.69%) | Match |
| typeorm | 6.70 → 6.56 (-2.14%) | 226.2 → 225.4 (-0.37%) | 170.5 → 173.4 (+1.71%) | Match |
| date-fns | 2.85 → 2.81 (-1.45%) | 133.3 → 132.5 (-0.58%) | 135.6 → 137.1 (+1.07%) | Match |
| opencode-core | 21.69 → 21.36 (-1.50%) | 1600.4 → 1582.0 (-1.15%) | 810.4 → 793.9 (-2.05%) | Match |
| lobehub | 154.55 → 152.73 (-1.18%) | 5732.5 → 5641.1 (-1.59%) | 4037.4 → 3948.3 (-2.21%) | Match |
| sentry | 73.18 → 72.02 (-1.58%) | 1912.9 → 1874.4 (-2.01%) | 1121.6 → 1118.0 (-0.32%) | Match |

#### Targeted repeat with cached symbols

A new warmup and twelve pairs in the opposite starting order repeated all eleven
projects with at least one increase. All eleven used less peak RSS. Of the ten
projects with a higher elapsed median, seven reversed direction. Drizzle ORM and
TypeORM remained slower by both timing methods. Next root had a higher elapsed
median and a lower order-balanced time. No single-threaded counts were repeated.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | — | -3.04% | -2.62% | -2.10% | 2/6 |
| Compiler-Unions | — | -0.11% | -1.43% | -0.29% | 3/6 |
| cal-diy | — | -1.66% | -1.60% | -0.76% | 2/6 |
| supabase-studio | — | -2.33% | -1.76% | -3.81% | 1/6 |
| mikro-orm | — | -0.51% | -0.70% | -0.93% | 2/6 |
| next-packages-next | — | -3.10% | -1.26% | -3.05% | 1/6 |
| next-root | — | -4.22% | +0.61% | -0.76% | 2/6 |
| nuxt | — | -4.97% | -0.06% | -1.48% | 2/6 |
| drizzle-orm | — | -0.13% | +3.25% | +0.79% | 4/6 |
| typeorm | — | -0.68% | +0.28% | +1.05% | 5/6 |
| date-fns | — | -0.03% | -1.13% | -0.81% | 3/6 |

#### Longer timing comparison

There were 40 additional default-checker pairs per remaining project. These have
their own warmup and are excluded from both preceding tables. Drizzle ORM went
from 45.33 to 46.46 ms and TypeORM from 168.41 to 172.82 ms. The two order-balanced
results were positive in 18 and 17 of 20 blocks respectively. Next root went from
399.96 to 394.53 ms but was slower by 0.42% after balancing. All three still had
lower peak RSS, with the same statuses and diagnostic hashes.

A separate phase comparison used `--extendedDiagnostics` and 32 alternating pairs.
Drizzle ORM reported configuration errors and spent no measured time checking.
Its parallel parse and resolution median went from 27 to 28 ms. The time outside
the compiler's total increased from 7.83 to 8.56 ms. On TypeORM the latter went
from 8.99 to 10.16 ms, but the median end-to-end time in this instrumented run
decreased from 170.46 to 168.11 ms. These millisecond-resolution phase timers
include different work from the catalog command. They suggest examining the file
loader and the work outside the compiler timer. They cannot isolate cleanup costs.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| next-root | — | -3.86% | -1.36% | +0.42% | 12/20 |
| drizzle-orm | — | -0.19% | +2.50% | +2.54% | 18/20 |
| typeorm | — | -0.54% | +2.62% | +0.88% | 17/20 |

### Borrowing file paths during loading

The parallel loader used to create both a normalized file name and a canonical key for
each imported file. A successful lookup immediately discarded both copies. The revised
lookup uses [`Cow<str>`](https://doc.rust-lang.org/std/borrow/enum.Cow.html) where
possible and materializes an owned path on a miss. `Path` wraps an `Arc<str>`
and implements [`Borrow<str>`](https://doc.rust-lang.org/std/borrow/trait.Borrow.html).
The canonical key has the same equality and hashing behavior in both representations.
The task still stores the original casing. A new key can share its allocation with the
name only when they compare equal. This extends an existing borrowed-key pattern to
the loader after the phase comparison identified parsing and resolution as a target.

A parse round borrows its task list until the [Rayon scope](https://docs.rs/rayon/latest/rayon/fn.scope.html)
has joined. Each job reads
its existing task. A speculative import with a known task cannot pass the original
claim check because the task map stays immutable for this round. The loader skips
that lookup and clones a name and key only after the claim succeeds. This preserves
the depth rule, the exclusion of synthetic imports from speculation and the order of
the actual load. Separate ownership is still required for a task that outlives its
parent's stack frame.

The sequential load now walks helper imports, JSX imports, regular imports and string
augmentations in order without allocating a temporary list. The prefetch sizes the
resolution list from the actual import count. Extension checks can use a string key
and iterate the extension groups directly. This changes neither the checker count
nor the accepted file extensions.

The pinned compiler run with the dev runner's default 20-second timeout had seven
timeouts while other builds were active. All seven also timed out on the unchanged
compiler in a two-worker repeat at 20 seconds. Five timed out on the candidate in
that repeat. The full Go-history run at the conformance driver's 120-second timeout
completed 15,854 variants with only the three known differences. The parallel fast run at the same 120-second limit completed
all variants with five known differences. These included the two listed scheduling
differences, `checkOrderAwaitedCycle` and `clonedTypeParameterUnionOrder`. The
260 regression invocations passed. The Go language-service harness passed 4,243 groups and skipped
408. The default AST, parser, compiler and checker suites passed 161 cases. The
plain-pointer and shared-graph configurations passed 148 each without the parser.
The API, codec, content-mapper and project suites passed 475 with two ignored.
The core, command execution and incremental suites passed 264 with one ignored in a
Git checkout. Five cancellation and watch cases initially failed in the source
archive. Exactly the same five failed in an unmodified archive with the same pinned
reference. All five passed in the checkout. Formatting, source lint, strict Clippy,
all-target and all-feature checks, and WASI passed.

The CLI suite has 168 distinct cases. The sandboxed run could not complete the
Unix termination and watch checks. The termination case passed with local socket
access. I stopped the remaining duplicate sandboxed watches after starting the
separate watch run with macOS file events. All 20 watch cases passed. The union
of the passes across the logs covered all 168 names, including the checker
retirement and poisoned-region checks.

All 22 projects used less peak RSS and retired fewer single-threaded instructions.
The median changes were −2.31% and −1.98% respectively. Thirteen elapsed medians
fell and nine rose, with a catalog median of −0.56%. The independent order check
gave −2.25% for RSS, −2.02% for instructions and +0.07% for elapsed time. It
showed a +0.02% increase in RSS on Compiler-Unions and eleven positive elapsed
changes. No increase is rounded away in the follow-up selection.

The initial comparison used four pairs for instructions and ten for elapsed time
and RSS. The synthetic workload used ten in each mode. All statuses and diagnostic
hashes matched.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 71.05 → 68.34 (-3.82%) | 1881.5 → 1830.7 (-2.70%) | 965.0 → 959.5 (-0.58%) | Match |
| xstate-main | 5.28 → 5.18 (-1.94%) | 223.0 → 216.0 (-3.16%) | 116.3 → 116.4 (+0.05%) | Match |
| webpack | 9.08 → 8.81 (-2.98%) | 439.9 → 426.1 (-3.15%) | 140.6 → 140.7 (+0.07%) | Match |
| mui-docs | 33.96 → 32.73 (-3.63%) | 1422.6 → 1388.3 (-2.41%) | 1029.7 → 1033.8 (+0.39%) | Match |
| Compiler | 1.47 → 1.42 (-3.45%) | 73.8 → 73.5 (-0.38%) | 61.1 → 60.2 (-1.51%) | Match |
| Compiler-Unions | 2.51 → 2.47 (-1.65%) | 78.6 → 78.5 (-0.11%) | 89.5 → 89.4 (-0.14%) | Match |
| cal-diy | 27.16 → 26.90 (-0.98%) | 1545.7 → 1511.7 (-2.20%) | 629.8 → 635.9 (+0.96%) | Match |
| formbricks-web | 35.61 → 35.34 (-0.77%) | 1714.8 → 1670.8 (-2.56%) | 711.7 → 700.7 (-1.54%) | Match |
| supabase-studio | 40.05 → 38.76 (-3.20%) | 1423.6 → 1382.1 (-2.92%) | 762.5 → 754.3 (-1.07%) | Match |
| t3code-server | 30.05 → 29.61 (-1.46%) | 1417.8 → 1379.2 (-2.72%) | 622.4 → 610.3 (-1.95%) | Match |
| mikro-orm | 36.75 → 36.35 (-1.10%) | 1433.2 → 1431.5 (-0.12%) | 563.7 → 566.2 (+0.45%) | Match |
| next-packages-next | 15.07 → 14.73 (-2.22%) | 579.5 → 559.0 (-3.54%) | 235.1 → 233.8 (-0.54%) | Match |
| next-root | 16.47 → 16.15 (-1.93%) | 436.0 → 418.7 (-3.98%) | 388.5 → 379.3 (-2.36%) | Match |
| storybook | 8.47 → 8.30 (-2.04%) | 426.6 → 409.0 (-4.12%) | 167.4 → 166.1 (-0.75%) | Match |
| nuxt | 8.64 → 8.46 (-2.02%) | 426.5 → 406.8 (-4.64%) | 184.2 → 191.3 (+3.89%) | Match |
| playwright | 6.43 → 6.26 (-2.64%) | 400.3 → 392.9 (-1.85%) | 124.5 → 123.6 (-0.66%) | Match |
| drizzle-orm | 1.47 → 1.44 (-2.52%) | 93.0 → 92.2 (-0.96%) | 45.1 → 45.8 (+1.53%) | Match |
| typeorm | 6.69 → 6.55 (-2.13%) | 226.4 → 224.1 (-1.01%) | 169.9 → 170.3 (+0.25%) | Match |
| date-fns | 2.85 → 2.81 (-1.49%) | 132.7 → 132.2 (-0.41%) | 133.8 → 136.7 (+2.12%) | Match |
| opencode-core | 21.64 → 21.36 (-1.32%) | 1597.9 → 1576.2 (-1.36%) | 799.2 → 790.5 (-1.08%) | Match |
| lobehub | 154.57 → 152.93 (-1.06%) | 5714.7 → 5649.1 (-1.15%) | 4072.3 → 3888.4 (-4.52%) | Match |
| sentry | 72.69 → 72.50 (-0.26%) | 1912.9 → 1873.8 (-2.04%) | 1119.9 → 1112.4 (-0.67%) | Match |

#### Targeted repeat with borrowed paths

The opposite starting order gave twelve new pairs on the nine first-pass
increases. Five elapsed medians reversed. Four were still higher by both timing
methods. Nuxt's ordinary median went down, but its balanced result was still
positive. MUI docs had three candidate runs above 1.28 seconds in the first ten
pairs, which moved its balanced result to +12.21%. There was one such run in each
binary in the repeat. Both timing methods favored the candidate in the repeat.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| xstate-main | — | -3.05% | -1.48% | -1.15% | 1/6 |
| webpack | — | -2.74% | -1.30% | -2.88% | 2/6 |
| mui-docs | — | -2.10% | -3.56% | -2.67% | 1/6 |
| cal-diy | — | -2.48% | -1.86% | -2.03% | 1/6 |
| mikro-orm | — | -1.68% | +1.25% | +2.54% | 4/6 |
| nuxt | — | -4.51% | -0.67% | +0.83% | 4/6 |
| drizzle-orm | — | -0.99% | +1.34% | +0.87% | 4/6 |
| typeorm | — | -0.72% | +1.28% | +1.06% | 5/6 |
| date-fns | — | -0.57% | +1.12% | +0.99% | 5/6 |

Four more projects had an elapsed increase only when balancing the run order.
They also received twelve pairs. All four reversed on elapsed time by both
methods. Compiler-Unions went from 82,378,752 to 82,321,408 bytes of RSS
(−0.07%). Balanced RSS rose by 0.06%, with three of six blocks higher.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compiler-Unions | — | -0.07% | -1.97% | -2.42% | 2/6 |
| supabase-studio | — | -3.17% | -0.58% | -0.27% | 2/6 |
| next-packages-next | — | -4.17% | -0.37% | -0.43% | 2/6 |
| opencode-core | — | -1.22% | -1.48% | -1.05% | 2/6 |

#### Forty-pair comparison on the earlier increases

The longer comparison repeated the same three projects as the cached-symbol
version, each with 40 fresh pairs and a separate warmup. The Drizzle ORM and
TypeORM elapsed medians were now lower, with small increases after balancing
the order. For Drizzle ORM the candidate was slower in 14 of 20 blocks. Next root
had the opposite split. The time difference depends on how the two run orders
are combined, so these samples cannot establish that the slowdowns are gone.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| next-root | — | -4.03% | +0.47% | -0.09% | 10/20 |
| drizzle-orm | — | -0.98% | -0.65% | +1.62% | 14/20 |
| typeorm | — | -1.22% | -0.30% | +0.02% | 11/20 |

MikroORM, Nuxt and date-fns also had a higher ordinary or order-balanced time on
repeat. A separate 40-pair run on each showed an improvement for MikroORM. Nuxt
split the blocks evenly. Date-fns was slower in all 20 blocks. Its elapsed median
went from 136.81 to 137.82 ms. This is the clearest remaining timing regression
in the borrowed-paths version.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| mikro-orm | — | -0.69% | -1.20% | -1.60% | 4/20 |
| nuxt | — | -4.75% | +0.32% | +0.27% | 10/20 |
| date-fns | — | -0.58% | +0.74% | +1.28% | 20/20 |

### Checking missing files before walking directory components

On date-fns, the pinned compiler reports TS6379, a configuration error. This workload
exercises file loading and build information even though checking stops early. In
40 instrumented pairs the borrowed-paths version used 63.5 ms for parsing compared
with 62 ms originally. Elapsed time outside the compiler's total went from 8.15 to
9.25 ms. The build-info package lookup took 20 ms in both versions. It was a large
part of this short command and offered a way to recover time without skipping
destructors or changing incremental output.

The reference's `execute/incremental/program.go` asks for a real path when a package
file or its directory exists. In `vfs/osvfs/os.go` the OS wrapper returns the
original spelling if native resolution fails. The Rust macOS implementation normally
allocates strings for the walk and queries one path component at a time. A missing
final file under an existing directory pays for that whole walk.

For absolute macOS paths without a slash followed by two dots the new version calls
[`symlink_metadata`](https://doc.rust-lang.org/std/fs/fn.symlink_metadata.html)
before allocating the walk buffers. Only `NotFound` takes the early return.
Other errors, including a platform symlink limit, still use the original walk.
A successful probe supplies only the final component's type, and only if there has
been no link expansion. The walk still resolves the original casing, symlink targets
and parent components. The probe result stays local to that call. A test looks up a
missing file under a relative symlink, creates it, and checks that the new lookup
resolves the target. No results are stored across lookups. Linux and Windows retain
their native implementations.

This differs from a prefix cache as considered in [the dev loop study](perf-dev-loop.md).
It introduces no cache lifetime or invalidation rules. An existing leaf under a symlink
can cost an extra system call. The filesystem can also change between observations.
The comparison covers the behavior of a single macOS host.

All 96 VFS, 82 compiler, 58 command-execution and 35 incremental integration
cases passed. The 168 CLI cases passed in a single run with access to local
sockets and filesystem events. All 260 default and fast regression invocations
passed. The pinned language-service harness passed 4,243 groups and skipped 408.
The first Go-history baseline run timed out on
`relationComplexitySharedCheckOrder(checkorder=default)` under concurrent load.
It passed in isolation in 25 seconds. A full repeat at the same 120-second
per-case limit completed all 15,854 variants with the three known differences
and no timeout. Formatting, source checks, Clippy with warnings denied,
all-feature compilation and WASI passed. The parallel fast full-suite result
in the previous section is for the earlier borrowed-paths patch.

There was one warmup per binary and mode, then four pairs for instructions and
ten for default-checker elapsed time and RSS. Single-threaded instruction and
default-checker peak RSS medians were lower on all 22 projects. The median changes
were −2.05% and −2.26%. Both stayed lower on all projects with the order-balanced
estimator, at −2.04% and −2.31% across the catalog. Elapsed medians were lower on
14 projects, with a median change of −0.35%. The order-balanced result was −0.67%,
with 15 of 22 lower. Date-fns went from 132.3 to 115.4 ms. A separate synthetic
diagnostics comparison used ten pairs per mode. All status and diagnostic
comparisons matched.

The performance builds came from clean applications of alternative patches to the
same original source. The workspace also includes documentation and comment updates.
All non-comment Rust lines in changed files were compared with the measured source.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.58 → 68.37 (-3.12%) | 1875.6 → 1832.8 (-2.28%) | 1042.1 → 1030.1 (-1.15%) | Match |
| xstate-main | 5.28 → 5.18 (-1.92%) | 223.6 → 217.1 (-2.93%) | 122.6 → 119.6 (-2.45%) | Match |
| webpack | 9.08 → 8.92 (-1.79%) | 439.6 → 427.7 (-2.71%) | 161.8 → 160.8 (-0.59%) | Match |
| mui-docs | 32.93 → 32.23 (-2.12%) | 1422.9 → 1387.0 (-2.52%) | 1069.7 → 1068.6 (-0.10%) | Match |
| Compiler | 1.47 → 1.42 (-3.39%) | 73.6 → 73.6 (-0.12%) | 59.8 → 59.3 (-0.90%) | Match |
| Compiler-Unions | 2.51 → 2.46 (-1.69%) | 78.7 → 78.5 (-0.24%) | 90.4 → 90.6 (+0.20%) | Match |
| cal-diy | 27.41 → 26.54 (-3.18%) | 1538.9 → 1523.0 (-1.04%) | 683.3 → 682.1 (-0.17%) | Match |
| formbricks-web | 36.60 → 35.33 (-3.45%) | 1708.7 → 1670.5 (-2.23%) | 733.9 → 737.9 (+0.55%) | Match |
| supabase-studio | 39.65 → 39.19 (-1.16%) | 1418.9 → 1379.8 (-2.75%) | 780.8 → 775.1 (-0.74%) | Match |
| t3code-server | 30.21 → 29.36 (-2.84%) | 1416.6 → 1379.2 (-2.65%) | 649.8 → 640.8 (-1.37%) | Match |
| mikro-orm | 37.09 → 36.52 (-1.54%) | 1430.5 → 1420.1 (-0.73%) | 578.5 → 577.2 (-0.24%) | Match |
| next-packages-next | 15.06 → 14.75 (-2.07%) | 579.9 → 559.3 (-3.55%) | 230.8 → 229.8 (-0.47%) | Match |
| next-root | 16.45 → 16.13 (-1.94%) | 436.3 → 419.2 (-3.92%) | 389.5 → 392.1 (+0.69%) | Match |
| storybook | 8.48 → 8.31 (-2.03%) | 425.4 → 409.5 (-3.74%) | 168.4 → 165.7 (-1.61%) | Match |
| nuxt | 8.65 → 8.49 (-1.84%) | 427.7 → 409.1 (-4.36%) | 186.2 → 189.7 (+1.88%) | Match |
| playwright | 6.43 → 6.26 (-2.63%) | 407.5 → 393.7 (-3.38%) | 122.3 → 117.2 (-4.18%) | Match |
| drizzle-orm | 1.47 → 1.44 (-2.11%) | 93.1 → 92.3 (-0.91%) | 44.0 → 44.8 (+1.69%) | Match |
| typeorm | 6.69 → 6.55 (-2.12%) | 226.1 → 224.0 (-0.97%) | 166.8 → 170.1 (+1.98%) | Match |
| date-fns | 2.85 → 2.58 (-9.57%) | 133.2 → 132.1 (-0.77%) | 132.3 → 115.4 (-12.78%) | Match |
| opencode-core | 21.71 → 21.39 (-1.46%) | 1597.1 → 1579.8 (-1.09%) | 775.8 → 778.0 (+0.28%) | Match |
| lobehub | 154.59 → 153.05 (-1.00%) | 5730.0 → 5642.7 (-1.52%) | 4013.6 → 3942.7 (-1.77%) | Match |
| sentry | 72.61 → 72.15 (-0.64%) | 1913.7 → 1871.6 (-2.20%) | 1099.5 → 1103.6 (+0.37%) | Match |

#### Repeating higher medians

A second comparison used twelve fresh default-checker pairs in the opposite
starting order on the eight projects with higher elapsed medians. Three reversed
direction. Compiler-Unions had a higher RSS median in this repeat. All timings
below are separate from the catalog medians.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compiler-Unions | — | +0.24% | -1.77% | -1.87% | 0/6 |
| formbricks-web | — | -2.45% | +0.28% | +0.22% | 3/6 |
| next-root | — | -4.22% | +2.04% | +1.55% | 4/6 |
| nuxt | — | -3.01% | +1.37% | +0.46% | 4/6 |
| drizzle-orm | — | -0.83% | +0.29% | +0.96% | 5/6 |
| typeorm | — | -1.36% | +0.51% | +1.09% | 5/6 |
| opencode-core | — | -1.24% | -3.30% | -3.29% | 1/6 |
| sentry | — | -1.93% | -0.09% | -0.73% | 2/6 |

#### Additional checks after balancing run order

Two further projects were slower only when balancing the two run orders.
MUI docs reversed. MikroORM's ordinary median was within 0.01 ms in the repeat.
Both had lower order-balanced elapsed time.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| mui-docs | — | -2.22% | -1.61% | -5.90% | 2/6 |
| mikro-orm | — | -1.41% | -0.00% | -1.25% | 2/6 |

#### Longer checks on eleven projects

These comparisons use 40 fresh default-checker pairs, alternating the order
and excluding warmups. Each row gives 20 blocks. The first six include date-fns
and the projects with larger or recurring timing increases in earlier comparisons.
Date-fns was faster in all 20 blocks. Drizzle was slower in all 20. The balanced
change for Nuxt and TypeORM was +0.23%, with 11 of 20 blocks slower for each.
The original and candidate printed the same diagnostics and returned the same
status in every pair.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| mikro-orm | — | -1.93% | -0.56% | -0.69% | 9/20 |
| next-root | — | -4.37% | -0.20% | -0.71% | 5/20 |
| nuxt | — | -4.36% | +1.27% | +0.23% | 11/20 |
| drizzle-orm | — | -0.88% | +3.19% | +2.37% | 20/20 |
| typeorm | — | -1.03% | -0.39% | +0.23% | 11/20 |
| date-fns | — | -0.82% | -13.86% | -13.33% | 0/20 |

These five complete the follow-up for every project with a higher elapsed
estimate by either method. Opencode-core had higher medians by both methods in
this run after a decrease on the twelve-pair repeat. All eleven projects used
less peak memory by both estimators in the longer comparison. The increase on
Compiler-Unions in the twelve-pair run reversed again.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| mui-docs | — | -2.17% | -1.21% | -0.11% | 10/20 |
| Compiler-Unions | — | -0.16% | -0.43% | -0.47% | 9/20 |
| formbricks-web | — | -2.39% | -0.44% | -0.02% | 9/20 |
| opencode-core | — | -1.20% | +1.25% | +0.72% | 12/20 |
| sentry | — | -2.09% | -0.27% | -1.39% | 6/20 |

### What the Drizzle comparison measured

The pinned compiler calls `GetGlobalDiagnostics` after option errors. Only the
semantic and declaration passes are ruled out by those errors. The Go checker
pool collects the globals of *every* checker. The Rust checker can still run
deferred diagnostic callbacks during that step. See
`tsc/internal/compiler/program.go` at 2325–2346 and
`tsc/internal/compiler/checkerpool.go` at 483–491 in the pinned reference.

An instrumented comparison with the file lookup patch used 40 pairs with
`--extendedDiagnostics` and `TSRS_FRONTEND_STATS=1`. The median duration rose
from 47.31 to 48.56 ms. The parallel parse and resolution median was 29 ms for
both binaries. The median time outside the compiler's reported total rose
from 8.07 to 8.84 ms. That includes startup, reporting and cleanup. The phase
timers cannot separate those contributions.

As a separate cost probe I alternated the file lookup binary's ordinary
assignment with its existing `TSRS_CHECKER_ASSIGNMENT=random:42` debug mode.
Both runs used the default checker count. With the program already stopping at
the two option errors there were no file checks to schedule. Across 60 pairs
the elapsed medians were 46.93 and 45.81 ms. The median saving within two-pair
blocks was 1.26 ms, with savings in 26 of 30 blocks. Outputs matched. Changing
assignment would affect real semantic passes. The probe is excluded from
the release comparison and the implementation keeps the original assignment
policy.

### Deferring file assignment after option errors

The pool now owns the worker slots independently of their per-file assignment.
Each worker still receives the global pass and retains its diagnostics. When
the program already has errors and emit is disabled, a lookup for one file
can initialize its assignment on demand. This avoids precomputing the import
graph, groups, weights and leaf classification when the command will never use
them. Explicit assignments, an inherited assignment, a requested assignment dump,
the cost cache and diagnostic timing preserve the usual initialization.

A [OnceLock](https://doc.rust-lang.org/std/sync/struct.OnceLock.html#method.get_or_init)
publishes the owners, weights, touched bits and deep-file set together.
The initializer [upgrades the program owner](https://doc.rust-lang.org/std/sync/struct.Weak.html#method.upgrade)
before reading it. A later file request could already be running on the parser's
only worker. Dispatching the import graph back to that pool and waiting for the
result could block forever. The delayed initializer computes the same assignment
serially. The usual path can still run graph construction and grouping concurrently.
The two paths use the same file weights for scheduling and locality assignment,
eliminating a redundant scan. The nonincremental command binds the same sources
without copying bind diagnostics into a discarded vector.

A new integration case checks for TS5053 and TS2318, rejects an unexpected semantic
callback and requests a file on a parser worker afterwards. That request reports
TS2322. The case also passed in a separate process under `TSRS_FAST=1` and
`RAYON_NUM_THREADS=1` with two checkers.

Both default and Go debug dumps for Drizzle matched the file lookup build byte
for byte, including 1,554 file assignments and 6,147 directed import edges.
Extended diagnostics still use the usual assignment path. The integration suites
passed 83 compiler, 58 command execution, 35 incremental and 96 VFS cases. All
260 default and fast regression invocations passed. The language-service harness
passed 4,243 groups and skipped 408. The complete Go-history run covered 15,854
variants with only the three known UTF-8 differences. The parallel fast run
covered all 15,854 with those and two known scheduling differences in
`checkOrderAwaitedCycle` and `clonedTypeParameterUnionOrder`. Formatting, source checks,
strict Clippy, the all-features build check and WASI passed.

The CLI suite passed 167 cases on the first run. In
`edits_through_a_symlinked_directory_by_build_watch`, the next watch cycle
still showed TS2322 after the erroneous assignment was corrected. This case
passed six consecutive runs in isolation. I then ran both symlink edit cases
together four times per binary on the file lookup and deferred assignment
versions in alternating order. All 16 additional cases passed. This covers all
168 distinct CLI cases across runs. The original failure remains unexplained.

The focused comparison of Drizzle used four single-threaded and 40
default-checker pairs. The ordinary elapsed median fell from 45.9 to 45.0 ms
(−1.80%). Its balanced median was −0.49% with eight of twenty blocks slower.
Peak RSS fell by 1.43% and retired instructions by 2.42%. The timed command
did not request an assignment dump or diagnostic statistics. This focused run
is separate from both the catalog and the longer follow-ups.

The catalog used four pairs for single-checker instructions and ten pairs for
default-checker RSS and elapsed time after one warmup per binary and mode.
The median change across projects was −1.93% for instructions, −2.41% for RSS
and −0.19% for elapsed time. All 22 instruction and memory medians fell.
Elapsed time fell on 14 projects and rose on eight. With run order balanced
the changes were −2.04%, −2.54% and −0.19%. All instruction and memory results
were still lower and 12 elapsed results were lower. The synthetic workload used
ten pairs per mode. All exit statuses and diagnostic hashes matched.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| vscode | 70.54 → 68.45 (-2.96%) | 1882.6 → 1830.7 (-2.76%) | 1080.2 → 1069.7 (-0.98%) | Match |
| xstate-main | 5.28 → 5.18 (-1.84%) | 222.8 → 215.8 (-3.11%) | 117.9 → 117.7 (-0.19%) | Match |
| webpack | 9.08 → 8.81 (-2.95%) | 442.8 → 427.6 (-3.42%) | 160.0 → 160.1 (+0.05%) | Match |
| mui-docs | 32.75 → 32.12 (-1.92%) | 1417.2 → 1390.7 (-1.86%) | 1070.5 → 1065.6 (-0.46%) | Match |
| Compiler | 1.47 → 1.42 (-3.47%) | 73.7 → 73.5 (-0.29%) | 61.1 → 62.1 (+1.65%) | Match |
| Compiler-Unions | 2.51 → 2.46 (-1.69%) | 78.8 → 78.5 (-0.29%) | 89.0 → 90.2 (+1.29%) | Match |
| cal-diy | 27.13 → 26.44 (-2.55%) | 1548.5 → 1505.1 (-2.80%) | 689.6 → 686.8 (-0.41%) | Match |
| formbricks-web | 35.91 → 35.02 (-2.48%) | 1710.9 → 1669.7 (-2.41%) | 730.0 → 723.8 (-0.85%) | Match |
| supabase-studio | 39.50 → 38.81 (-1.75%) | 1426.4 → 1381.1 (-3.17%) | 762.6 → 759.9 (-0.36%) | Match |
| t3code-server | 30.05 → 29.35 (-2.31%) | 1415.2 → 1378.6 (-2.58%) | 627.6 → 626.4 (-0.19%) | Match |
| mikro-orm | 36.75 → 36.51 (-0.65%) | 1443.4 → 1412.6 (-2.13%) | 566.8 → 564.2 (-0.45%) | Match |
| next-packages-next | 15.07 → 14.94 (-0.88%) | 575.6 → 559.4 (-2.82%) | 230.0 → 226.8 (-1.39%) | Match |
| next-root | 16.44 → 16.12 (-1.94%) | 438.6 → 418.3 (-4.64%) | 383.4 → 386.2 (+0.73%) | Match |
| storybook | 8.47 → 8.40 (-0.86%) | 422.4 → 409.3 (-3.09%) | 166.2 → 166.7 (+0.26%) | Match |
| nuxt | 8.63 → 8.49 (-1.64%) | 425.8 → 406.4 (-4.57%) | 186.2 → 189.7 (+1.86%) | Match |
| playwright | 6.43 → 6.26 (-2.62%) | 405.3 → 395.6 (-2.37%) | 124.6 → 124.2 (-0.32%) | Match |
| drizzle-orm | 1.48 → 1.44 (-2.28%) | 93.0 → 91.8 (-1.30%) | 45.2 → 45.1 (-0.19%) | Match |
| typeorm | 6.69 → 6.54 (-2.14%) | 226.1 → 224.9 (-0.54%) | 171.1 → 171.7 (+0.35%) | Match |
| date-fns | 2.85 → 2.62 (-8.05%) | 132.8 → 132.0 (-0.61%) | 136.1 → 118.8 (-12.70%) | Match |
| opencode-core | 21.68 → 21.40 (-1.27%) | 1603.6 → 1579.5 (-1.50%) | 781.1 → 780.4 (-0.08%) | Match |
| lobehub | 154.64 → 153.00 (-1.06%) | 5745.8 → 5634.2 (-1.94%) | 3930.7 → 3892.3 (-0.98%) | Match |
| sentry | 72.61 → 72.15 (-0.63%) | 1916.9 → 1870.6 (-2.41%) | 1097.3 → 1102.7 (+0.49%) | Match |

#### Repeating the initial timing increases

Each of the eight higher elapsed medians got twelve further pairs in the
opposite starting order. Three reversed direction. Next and Nuxt remained
higher by both estimators. Two additional projects had higher initial
elapsed times only on the order-balanced measure. Cal-diy rose in the repeat
and Playwright fell. The new comparisons all had lower memory medians.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| webpack | — | -2.70% | -1.49% | -2.30% | 2/6 |
| Compiler | — | -0.23% | -1.66% | -1.34% | 2/6 |
| Compiler-Unions | — | -0.22% | +0.28% | -0.32% | 3/6 |
| next-root | — | -3.83% | +2.39% | +1.79% | 4/6 |
| storybook | — | -3.85% | -1.88% | -0.86% | 2/6 |
| nuxt | — | -5.08% | +1.06% | +1.88% | 4/6 |
| typeorm | — | -1.18% | +1.14% | -0.01% | 2/6 |
| sentry | — | -2.19% | +0.46% | -0.36% | 3/6 |

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| cal-diy | — | -1.45% | +0.08% | +0.24% | 4/6 |
| playwright | — | -4.05% | -1.20% | -2.84% | 1/6 |

#### Longer comparisons on nine projects

I used 40 fresh default-checker pairs for the three projects with higher elapsed
medians in the file lookup version's longer run, date-fns and the five additional
projects with a higher timing estimate on the twelve-pair repeat. This set includes
Drizzle for a second independent longer comparison. The results below exclude
the warmups, initial screen and earlier pairs.

| Project | Instructions | RSS | Elapsed | Balanced elapsed | Slower blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| drizzle-orm | — | -1.41% | -0.03% | -0.32% | 9/20 |
| Compiler-Unions | — | -0.24% | +0.39% | +0.06% | 10/20 |
| cal-diy | — | -2.27% | -0.46% | -0.86% | 7/20 |
| next-root | — | -4.38% | -0.04% | -0.56% | 8/20 |
| nuxt | — | -4.41% | -0.73% | +0.15% | 11/20 |
| typeorm | — | -1.20% | +0.49% | -0.06% | 9/20 |
| date-fns | — | -0.47% | -13.64% | -13.21% | 2/20 |
| opencode-core | — | -1.32% | -0.37% | +0.01% | 10/20 |
| sentry | — | -2.03% | +0.41% | -0.26% | 7/20 |

The original 40-pair Sentry series timed out in the ninth pair. Two fresh
attempts also timed out. The timer recorded 525, 1,042 and 472 seconds of elapsed
time despite about 13 CPU seconds for each process. The partial series are
preserved separately in the archive and excluded. The table uses a fourth
attempt with a new warmup and a complete set of 40 pairs.

Drizzle's balanced change was −0.32%, with nine slower blocks out of twenty,
after +2.37% and twenty slower blocks in the preceding version. Date-fns
remained substantially faster. The small increases on Compiler-Unions
and TypeORM were split evenly or close to evenly across blocks. Nuxt's
ordinary median was lower while the balanced median was slightly higher. Sentry's
ordinary median rose 0.41%, with seven of twenty slower blocks and a balanced
change of −0.26%. Peak RSS fell on all nine projects.

For each 40-pair elapsed comparison the study also reports the sixth and
fifteenth ordered percent changes from the 20 opposite-order blocks. This
is the [sign-test interval for a median](https://www.stat.umn.edu/geyer/5102/examp/sign.html)
with nominal 95.86% coverage for independent blocks with a common continuous
distribution. One machine can drift, adjacent blocks can be correlated, and
some projects were selected because of a previous increase. Treat these
intervals as a description of variation. They are neither simultaneous bounds
across the catalog nor a test for equivalence. The interval for date-fns was entirely below zero.
The remaining eight intervals included zero. There is no comparable evidence
for an increase in these follow-ups, but the ordinary and balanced medians still
include increases. The no-regression condition is unproven.

### One-shot build diagnostics

A synthetic workload isolates the cost of keeping source text for the final error summary. The root config has an empty files list and references 40 sibling projects. Each has a single `index.ts` containing a 1 MiB leading comment followed by `export const result: number = "bad";`. The compiler options are `{"composite":true,"noEmit":true,"skipLibCheck":true,"types":[],"strict":true,"target":"es2024"}`.

This workload amplifies the lifetime of failed files and is excluded from the catalog medians.
It uses `TSRS_FAST=1 tsrs -b . --force --pretty false` with the same checker settings as
the catalog. All candidates returned exit code 2 with 40 TS2322 diagnostics.

| Project | Instructions, billions | Peak RSS, MiB | Wall, ms | Diagnostics |
| --- | ---: | ---: | ---: | --- |
| Broader migration | 1.37 → 1.49 (+8.91%) | 103.6 → 77.1 (-25.59%) | 34.1 → 37.1 (+8.91%) | Match |
| Ownership first | 1.37 → 1.35 (-1.70%) | 103.6 → 68.1 (-34.34%) | 34.1 → 33.7 (-0.97%) | Match |
| Typed header, nine pairs | 1.37 → 1.35 (-1.81%) | 103.1 → 69.4 (-32.75%) | 33.9 → 33.2 (-2.14%) | Match |
| Typed links, ten pairs | 1.37 → 1.35 (-1.78%) | 103.1 → 69.2 (-32.90%) | 34.1 → 33.4 (-1.93%) | Match |
| Shared workers, ten pairs | 1.37 → 1.35 (-1.78%) | 103.1 → 70.0 (-32.09%) | 33.4 → 32.5 (-2.62%) | Match |
| Cached symbols, ten pairs | 1.37 → 1.34 (-2.03%) | 103.8 → 67.7 (-34.79%) | 33.9 → 33.5 (-1.19%) | Match |
| Borrowed paths, ten pairs | 1.37 → 1.34 (-2.10%) | 103.9 → 69.3 (-33.28%) | 34.2 → 33.1 (-3.20%) | Match |
| File lookup, ten pairs | 1.37 → 1.34 (-2.43%) | 103.8 → 68.5 (-33.98%) | 33.8 → 33.0 (-2.26%) | Match |
| Deferred assignment, ten pairs | 1.37 → 1.34 (-2.34%) | 103.4 → 70.9 (-31.42%) | 34.0 → 32.9 (-3.30%) | Match |
