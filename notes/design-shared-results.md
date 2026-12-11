# design-shared-results: copy finished results between checker threads (design and prototype, 2026-12-07)

Question: with `--fast`, 16 checkers each compute the types of the declarations their files reach, and on t3code most
of that is work another checker has already finished. Can a checker take a finished result from another checker
instead, so that the output stays byte-identical? Which results can be taken, how does a checker know at runtime,
what has to be copied, what happens to type ids, what does it cost, and what would a full version take?

Implementation: `crates/tsrs_checker/src/sharedresults.rs`. On in one-shot `--fast` compilations unless
`TSRS_SHARED_RESULTS=0`, off elsewhere unless `TSRS_SHARED_RESULTS=1|shadow`, and off under Go-compatible history
whatever the variable says (docs/DEBUGGING.md, section 6.1). The trace in section 1 came from a measurement
build that is not in the tree.

**Verdict: a narrow version works on the two target projects and changed no output anywhere it was run, but it is
not exact by construction. Fast mode already accepts output that depends on checker history (docs/USAGE.md, side
effects), so it is on by default in one-shot `--fast` compilations (section 6.1), and stays off in watch mode,
`--build`, the language server, the API and the linter, where it has not been tested.**

- It shares one category: the type of a module-level `const`/`let`/`var` without a type annotation, when the
  computation read no state older than itself and the type is made only of intrinsic and literal types, references
  to declared classes and interfaces and to tuple targets, and unions of those. The importing checker rebuilds the
  type with its own interning constructors; it never holds another checker's types.
- With it on, `--fast` wall on one m8g.4xlarge: t3code-server 1.13 s → 0.87 s (bun check 1.4.5: 1.03 s),
  opencode-core 1.58 s → 1.32 s (bun: 1.20 s). Section 6 has the tables.
- Output: the same as main on all 1,392 top-400 configs and the 22 catalog projects with it on and in shadow mode,
  apart from the three top-400 configs that print their own timings; the determinism conformance gate passes in
  shadow mode. Shadow mode compared every import it could make (7,512 per t3code-server run, 9,974 per opencode-core
  run on the prototype's branch) with the local result: all the same type.
- Why it is not exact by construction: importing skips the computation's other effects in the importing checker
  (intermediate types, the types of the declarations it went through, cache entries), which are then created later
  or never. Type ids reach the output in two places (section 4), so a creation order that no sequential checker could
  have had can in principle change a union's order or a recursion cutoff. Nothing in the gates hit that; nothing
  rules it out either. The fast preset already accepts the milder version of this (fewer types created, in the same
  order); this goes further.
- Cost when off: one byte compare per variable-type computation and per call resolution, about +0.02% single-threaded
  instructions on the catalog in default mode (noise ±0.01%); wall and CPU pairs show no difference. Cost when on, on
  the projects it does not help: wall within noise, about +0.08% single-threaded instructions.

## 1. What the trace measured

The trace build recorded one span per computed variable/parameter/property type and per inferred return type:
checker, the file being checked, declaration, start, end, types created. On t3code-server `--fast` (16 checkers):

- Over the whole run, the outermost spans add up to 7.94 s of checker time; 4.44 s of it is spans whose declaration
  another checker had already finished before the span started (56%).
- `binCli.ts` is the file the critical path ends on. Its checker spends 954 ms in its window, of which 731 ms (77%) is
  declarations another checker had finished first. 476 ms of those have results made only of declaration-anchored
  types (the prototype's category before tuples were added).
- The declarations recomputed on the most checkers are Effect layers and RPC groups (`layerRuntimeDependencies` and
  `layerPullRequestService` in `server.ts`, `ServerWsRpcGroup` in `ws.ts`, the MCP toolkits' `handlers`).

So the ceiling for this project is large: the last checker to finish mostly repeats finished work.

## 2. Which results are history-independent, and how a checker tells at runtime

A result is safe to take if any checker computing it at any point would get a type that rebuilds to the same object,
and the computation has no effect that the output can see. The checker cannot prove that in general, but it already
tracks every way a result can depend on history, for its flow memo (notes/flow-memo.md): each such read "taints" the
open flow frames. The prototype wraps the computation in a transparent flow frame and adds a few counters:

| source of history dependence | where | detection | treatment |
| --- | --- | --- | --- |
| an outer call's signature is being resolved and is asked for again (re-entry returns `resolvingSignature` or a non-final contextual type) | `getResolvedSignature`, `getContextualTypeForArgumentAtIndex` | a stack of calls being resolved; re-entry records the stack index | unclean only if the index is below the stack height at entry (the outer call began before the computation) |
| a flow loop's in-process (incomplete) types | `getTypeAtFlowLoopLabel` | the loop's stack serial, compared with the flow memo serial at entry | unclean only if the loop began before the computation |
| the flow depth limit (2000) or the inlining level limit | flow.rs | event bits | unclean if the depth limit fired, or the inline limit fired with inlining already in progress at entry |
| a `flowTypeCache` read | flow memo | `FLAG_TYPE_CACHE` from the frame | unclean |
| a circular or in-progress type resolution | `pushTypeResolution` | `resolution_cycles` counter | unclean |
| a diagnostic, or TS2590 | `add_diagnostic`, the too-complex report | counters | unclean (the importer would not report it) |
| a type this checker cached from a computation that reported a diagnostic in another file | `add_diagnostic` (sharing on) | the diagnostic's file and the file being checked, by program position | in a later file: added to that file's diagnostics; in an earlier file not collected yet: the checker publishes nothing until it is (section 6.2) |
| an emptiness answer for an object type whose members were not resolved yet | `isEmptyAnonymousObjectType` | event bit | accepted; shadow mode checks it |

The flow memo itself is stricter: it treats any re-entry and any loop read as tainting, including those that began
inside the computation. For a whole declaration that is too strict: most re-entries are inner calls of the
initializer itself, which the importer's computation would re-enter the same way, so the prototype counts only
calls and loops that began before the computation.

Results outside the prototype's category but history-independent under the same test: inferred return types of
functions, types of parameters and properties, declared types of aliases, resolved signatures. Their results are
mostly anonymous object types, instantiations and signatures, which cannot be described by declaration anchors
(section 7).

## 3. What is copied, and what is not

Copied: only the result, as a post-order description (`Desc`): intrinsic type (one of 20, by index), string or
number literal (value and freshness), the declared type of a declaration, a reference to a declaration's type with
arguments, a tuple target (element flags, readonly) with arguments, a union of members. Declarations are shared AST
nodes, so the description holds their addresses. The importer resolves each anchor with
`get_symbol_of_declaration` and `get_declared_type_of_symbol`, and builds with `get_string_literal_type`,
`get_number_literal_type`, `get_fresh_type_of_literal_type`, `create_type_reference`, `get_tuple_target_type` and
`get_union_type`. Each of those interns, so the result is the same object the importer's own computation would have
ended at. A description is published only if the anchor resolves back to the same declared type in the publisher
(`shared_results_anchor`).

Not copied: everything else the computation would have done in the importer. The types of the declarations it went
through (they are computed, or imported, when the importer needs them), node and symbol links of the initializer,
resolved signatures of its calls, relation, instantiation and flow caches, intermediate types, instantiation counts.
The store is keyed by (program, declaration), one program at a time (`join`).

## 4. Type ids and creation order

A type's id is the checker's creation counter (`type_count`, checker_12.rs). Ids reach the output in two places:

- `compare_types` (utilities.rs), which orders union members: by flags, by names, by type-specific data, and by id
  only when all of those tie;
- `is_deeply_nested_type` (relater_1.rs), whose recursion cutoff counts only types with increasing ids.

An import creates, at the moment the computation would have run, the result's types that do not exist yet in the
importer, in description post order. The local computation would have created the same result types (interning)
plus its intermediates, in its own order. So after an import:

1. the result types exist with ids in post order rather than the computation's order;
2. the intermediates and the types of visited declarations do not exist; if needed later they get later ids.

The fast preset already accepts (2) when nothing is created out of order (the instantiation skips in docs/USAGE.md
create fewer types; every type that is still created keeps its relative order). (1)
and the later creation of visited declarations' types are new: the importer's history is no longer one that a
sequential checker could have had. The gates show no output change; they cannot show there is none.

The prototype does not renumber. What renumbering would have to reproduce: the importer's sequence of new ids is
the publisher's creation sequence for this computation, minus the types that already exist in the importer. A full
version would record that sequence in the publisher (every created type with its structure and the cache key it was
created under: intern table, instantiation cache, relation-driven instantiation) and replay it in the importer,
looking each record up in the importer's own tables and creating only the misses, in order. If the computation is
history-independent, that produces the same new types in the same order as running it, so ids stay those of a
sequential history. The limit is the condition itself: a record is valid only if what the computation creates does
not depend on what already exists, and caches make it depend (an instantiation cache hit in the importer skips the
creation of everything inside it, so the replay has to skip the same subtree). That needs cache hits recorded as
subtree boundaries in the publisher's log and checked in the importer.

## 5. The prototype

- `join` (checker creation): mode from the environment, off under Go-compatible history; the first checker of a
  program after the previous program's checkers are gone empties the store; a second program alive at the same time
  runs without sharing.
- `shared_results_enter` (before `getTypeOfVariableOrParameterOrProperty`'s worker, eligible declarations only):
  import if the store has a description, the mode is on and the symbol's type is not being resolved on this
  checker's stack; otherwise open the frame and save the counters.
- `shared_results_exit` (after the worker): the clean test (section 2); in shadow mode, build any stored
  description and panic unless it is the same type; if nothing is stored, publish a description or a "not
  describable" marker. An unclean result is not stored, so another checker can still publish it.
- The worker keeps its single call site; the off path is one byte compare and a branch.

`TSRS_SHARED_RESULTS_LOG=1` prints each publishing decision with its reason; `TSRS_SHARED_RESULTS_STATS=1` prints
totals at exit.

## 6. Measurements

One m8g.4xlarge (16 vCPU, Graviton 4), release builds of main (3b58c21e5) and this branch, `--fast`, every arm
alternating over 12 rounds; "+ sharing" is the same binary with `TSRS_SHARED_RESULTS=1`. Ratios are medians of
per-round ratios, with sign-test intervals.

| | main | this branch | + sharing | bun check 1.4.5 |
| --- | --- | --- | --- | --- |
| t3code-server wall | 1.47 s | 1.13 s | 0.87 s | 1.03 s |
| t3code-server CPU | 11.0 s | 10.3 s | 9.5 s | 12.5 s |
| t3code-server peak RSS | 1,492 MB | 1,454 MB | 1,377 MB | 1,061 MB |
| opencode-core wall | 1.60 s | 1.58 s | 1.32 s | 1.20 s |
| opencode-core CPU | 16.9 s | 16.8 s | 15.4 s | 9.0 s |
| opencode-core peak RSS | 2,053 MB | 2,052 MB | 1,916 MB | 738 MB |

Wall with sharing against bun check: t3code-server 0.843 (0.837..0.854), opencode-core 1.099 (1.089..1.119).

**Catalog, `--fast`** (6 rounds, same box): with sharing against main, geomean wall 0.968; t3code-server 0.592,
opencode-core 0.827, every other project within a few percent (projects under 0.3 s move in 10 ms steps).

**Exactness.** All 1,392 top-400 configs at `--fast` with sharing on and in shadow mode: output the same as main except
the three configs that print timings (NativeScript core spec and lib, zod bench), which differ on every run; no
shadow panic. The 22 catalog projects: the same output with sharing on and in shadow mode. `tsrs_determinism
conformance` with `TSRS_SHARED_RESULTS=shadow`: 38 runs, none failed.

### 6.1 On by default in one-shot `--fast` compilations

The CLI turns sharing on before a one-shot `--fast` compilation, batch or incremental, creates its program
(`Checker::enable_shared_results_by_default`). Measured against main (3b58c21e5) on m8g.4xlarge:

- 22 catalog projects, `--fast`, 6 alternating rounds, sharing on against `TSRS_SHARED_RESULTS=0` on the same binary:
  t3code-server 1.126 s to 0.874 s (0.774), opencode-core 1.577 s to 1.314 s (0.832); the other 20 between 0.988 and
  1.025, each inside its own per-round spread. Geomean wall 0.982, peak RSS 0.991. The output of main, sharing on and
  sharing off was the same on every project.
- 1,392 top-400 configs, `--fast` at 16 checkers with fresh build info (the incremental path), three passes of main,
  sharing on and sharing off: no timeouts, and every pass with sharing on printed main's output except the three
  configs that print timings, which differ between main's own passes too. A separate pass with
  `TSRS_SHARED_RESULTS_STATS=1` counted 225,798 imports: 640 configs imported at least one result, 208 more than 100,
  38 more than 1,000 (vscode `src` 9,201; the largest 14,971).
- `tsrs_determinism conformance` with `TSRS_SHARED_RESULTS=1`: 38 runs, none failed. It tests little of this: in a
  counting rerun of its scheduling sweep, about 13,500 of 17,400 checkers found another test program's checkers
  holding the store (the runner checks many programs at once), and the rest published results but imported none,
  since its fixtures are too small for one checker to need another checker's finished declaration.
- The suite with all baselines plus tsrs_cli's integration tests: 14,077 passes and no baseline differences, as on
  main.
- A checker pool with one checker (`--singleThreaded`, `--checkers 1`, a program with one file) stays out of the store
  (`Checker::note_shared_results_checker_count`): nothing could import what it publishes. Before that, the CI
  benchmark's single-threaded `--fast` runs retired 0.05% to 0.22% more instructions than main on the projects sharing
  does not help.

### 6.2 Diagnostics an importer skips

Only the checker that checks a file reports its diagnostics. The "diagnostics" test above looks only at the
computation itself: a clean computation can still read a type its checker cached from an earlier computation that
reported an error in another file. The checker that checks that file imports the result, never computes the type, and
the error is lost. In testdata/regressions/shared-results-cached-error, publisher.ts calls an `async` function from
lib.ts (TS2705 in lib.ts under `--lib es5`) and then declares `v = !f()`; lib.ts reads `v`. 7.1.0-rc.2 dropped lib.ts's
TS2705 in 57 of 300 `--fast --checkers 2 --checkerAssignment random:<n>` runs, never with `--singleThreaded` or
`TSRS_SHARED_RESULTS=0`, and main drops it in 299 of 300 runs of the schedule the test pins.

A single-threaded check reports a file's diagnostics once it has checked the file, so it keeps an error found while
checking an earlier file and drops one found while checking a later file. A checker that imports results therefore
keeps each diagnostic it reports in a file later in the program than the one it is checking, and the program adds
those to their files' diagnostics after the type-check pass (`add_cross_file_diagnostics`, batch and incremental),
with comment directives applied to them and copies of the file's own diagnostics dropped. Adding the diagnostics in
earlier files as well printed an error a single-threaded check drops (a two-file case with the files on two checkers),
so those are not added. Instead, after one in an earlier file whose diagnostics the program has not collected yet, the
checker publishes nothing until the program has collected that file: what other checkers import after that cannot
change the file's diagnostics. A diagnostic that a `// @ts-ignore` hides never prints and does not pause publishing;
one under `@ts-expect-error` does, since losing it would print TS2578. Diagnostics in files the program does not
report (a declaration file under `skipLibCheck`) count for none of this. Global diagnostics such as TS2468 need
nothing: the pool collects them from every checker.

On the 22 catalog projects at `--fast --checkers 4` and `16` (3 runs each), the output is the same as main's and as
`--fast --singleThreaded`'s. The pause costs some sharing where a project reports errors in earlier files: on one run
at 16 checkers opencode-core imported 8,279 results (main 8,644), cal-diy 1,139 (1,314) and vscode 6,671 (6,948).
Stopping for good instead of pausing imported 7,644 on opencode-core, and counting errors under `// @ts-ignore`
imported 2,287 on lobehub (11,061), all of whose pauses came from such errors. Against main, over 8 alternating rounds
on a 16-vCPU Graviton box, the geometric means were +0.3% wall and +0.2% CPU at 4 checkers and +0.7% wall and +0.5%
CPU at 16, with peak memory unchanged; opencode-core took +1.8% wall at 16.

## 7. What blocks the rest

Publishing decisions on one logged t3code-server `--fast` run (the same publishing logic as this branch; counts over
all 16 checkers; a declaration can appear once per checker that computed it before anyone published it; totals on
another run: 6,471 imported, 4,003 published, 1,982 not clean, 7,044 not describable):

| outcome | count |
| --- | --- |
| imported | 6,458 |
| published | 4,005 |
| not describable: anonymous object type | 6,459 |
| not describable: intersection 260, alias 137, mapped type 126, union origin 41, other 5 | 569 |
| not clean: re-entered an outer call | 1,871 |
| not clean: flow type cache | 81 |
| not clean: diagnostics | 7 |

On opencode-core: 8,818 imported, 1,558 published, 5,306 not clean, 4,676 not describable.

The two large groups are results that are anonymous object types (object literals, `Layer.effect(...)` results
whose type is an instantiated anonymous type, `as const` objects) and declarations computed while an outer call is
being resolved (a module-level `const x = f(...)` whose initializer is checked as part of resolving another call
first).

## 8. What a full version takes

1. **More of the result graph.** Anonymous object types need their members: symbols with declarations and types,
   signatures, index infos, recursively. Either a structural description with symbol anchors (members of an object
   literal are anchored by their property declarations) or the record/replay log of section 4.
2. **Exact creation order.** The record/replay with renumbering of section 4, including cache-hit subtree
   boundaries, and the node/symbol links the computation filled (the importer would otherwise compute them later, out
   of order, when it checks those nodes or reaches those declarations).
3. **Outer-call re-entry.** Results computed under an outer call's resolution depend on it; they could be published
   when computed at the top level by some checker (the prototype already lets a later clean computation publish),
   or computed eagerly in a clean context before the outer call. The second changes the importer's order again.
4. **Other kinds.** Inferred return types and parameter types (the trace's `R` spans) have the same clean test; their
   results are mostly signatures and anonymous types, so they depend on 1 and 2.
5. **Claiming.** Two checkers that need the same declaration at the same time both compute it. A claim with waiting
   would save that work but can deadlock across checkers through resolution cycles; a claim without waiting (compute
   anyway, first publisher wins) is what the prototype does.
6. **Proof.** A written argument that the clean test is complete (every history-dependent read is one of the
   tracked sources), the shadow mode run over the conformance suite and a large corpus, and the creation-order gate
   of 2.

Items 1 and 2 are most of the work: in effect a serializer for the checker's type graph and a replayer that
reproduces the checker's creation decisions, the same scale as the shared type layer that
notes/design-shared-type-layer.md declined. The difference from that design is that nothing here is shared at read
time: each checker owns all its types, so the read path costs nothing for checkers that do not import.

## 9. Reproduce

`tsrs -p <config> --fast` shares, `TSRS_SHARED_RESULTS=0` turns it off, `TSRS_SHARED_RESULTS=1` turns it on outside a
one-shot `--fast` compilation, `TSRS_SHARED_RESULTS=shadow` checks every import against a local computation, and
`TSRS_SHARED_RESULTS_STATS=1` prints the totals of section 7.
