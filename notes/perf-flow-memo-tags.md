# Flow memo: tag check before the slot (2026-12-07)

Base: main at 3b58c21e5. Measured on m8g.4xlarge boxes from the top-400 image (aws-bench-box), single-threaded unless
stated, release builds copied to fresh files before timing, paired alternating runs.

## Why look here

The top-400 profile (2026-12-06) found tsrs's lead over tsgo smallest on configs where flow analysis is a large share
of checking (correlation of the tsrs/tsgo CPU ratio with the flow share +0.45). The work census counted 35% of
sampled flow steps as revisits of a (reference, flow node) pair already walked in the same function.

## What the census says about the revisits

A diagnostic build (not landed) classified every sampled revisit on 15 flow-heavy configs (gstack, mermaid e2e/dom,
hyperframes scripts, univer common/debugger, handsontable, codegraph, oh-my-codex, openclaude, worldmonitor root, e2e
and convex, langfuse web, supabase root, astryx root, open-design daemon). Share of revisited steps:

| reason | share |
| --- | --- |
| node between memo consult points (every fourth node, by design) | 34% |
| the step where the memo hits | 17% |
| short frame, not stored by design (`flow_memo_keeps`) | 15% |
| element access reference, no memo key (97% of them with a literal argument: `x["a"]`, `x[0]`) | 14% |
| frame ran inside an instantiation, not stored | 7% |
| reference-position or property-symbol taint | 4% |
| loop iterations inside one walk | 3% |

openclaw `scripts/` differs: 28% loop iterations inside one walk, 14% element accesses, 12% frames under a reduce
label (try/finally) or an inlined condition.

Memo lookups miss 86-89% of the time on these configs (gstack: 14% of lookups at a frame's first node hit, 8% at
the node ending its iteration, 10% at checkpoints).

## The memo saves instructions, not cycles

`TSRS_FLOW_MEMO=0` against the default on the 15 configs: +4.0% instructions geomean (up to +10.6% on openclaude),
-0.03% cycles. Paired CPU on gstack and univer: within ±1%. The table size moves cycles the other way from
instructions (`TSRS_FLOW_MEMO_BITS`, geomean of medians of 3 against 12 bits):

| bits | slots | instructions | cycles |
| --- | --- | --- | --- |
| 8 | 8 KB | +0.90% | -0.59% |
| 10 | 32 KB | +0.24% | -0.58% |
| 14 | 512 KB | -0.08% | +1.49% |

Paired CPU, 10 bits against 12, 10 pairs: -0.4% to -0.5% on all 6 configs measured.

A cycles profile of openclaude put 41% of `get_type_at_flow_node`'s own time (1.7% of the run) on the compare after
the slot load; on gstack the same compare was 1.8% of all cycles. Each lookup touched a random line of a 128 KB table
that the rest of the checker keeps evicting, and nearly every lookup missed.

## The change

A byte per slot holds a fingerprint of the slot's (flow node, key), from the top byte of the slot hash (0 = empty). A
lookup compares the tag first and reads the slot only on a match. The tags take 4 KB. The slot index, the stores and
therefore every memo answer are unchanged.

Results (release builds, paired alternating runs on two boxes):

| workload | CPU | instructions |
| --- | --- | --- |
| the 15 configs above and openclaw `scripts/`, single-threaded, 12 pairs | median -0.6%, 15 of 16 lower, worst +0.8% (worldmonitor e2e, inside noise) | +0.0% to +0.3% |
| openclaw `scripts/`, openclaude, astryx, supabase, langfuse web, gstack at 8 checkers on 8 cores, 10 pairs | -0.3% to -1.2%, all six lower | |
| same, wall | openclaude -1.8%, supabase -0.9%, openclaw -0.8%, the others within ±0.4% | |
| top 400, 1,392 configs | (8 at once: too noisy for CPU) | +0.03% geomean, worst +0.33% among configs over 1 G instructions |
| catalog, 22 projects, single-threaded wall, 4 pairs | -0.21% geomean, 14 of 22 lower; only webpack outside noise (+0.33% ±0.25) | +0.07% geomean, worst +0.17% (Compiler) |

Output is identical everywhere (top 400: all but the three configs that print their own timings; catalog: at 1 and 4
checkers), peak memory within ±0.2%, conformance unchanged. With the tag in place, 10 bits no longer helps (CPU +0.6%
to -0.6%, all inside noise; instructions +0.1% to +1.3%), so the table stays at 12.

## Measured and not landed

- Memo keys for element accesses with a literal argument (`x["a"]`, `x[0]`): `write_flow_memo_reference` accepting an
  `ElementAccessExpression` whose argument is `is_string_or_numeric_literal_like`, keyed by the literal's kind and
  text. A test case with such references matched tsgo with the memo on, off and in shadow mode, and shadow mode was
  clean on all 16 configs. Instructions -0.6% on openclaude, +0.0% on astryx (where element accesses were 45% of
  revisits; not checked why, probably short frames the memo does not keep), +0.1% to +0.4% elsewhere. Not worth the
  frames it adds.
- A smaller table without the tag: -0.4% to -0.5% CPU, but up to +1% instructions; the tag gets the same cycles
  without losing hits.

## Leads

- Short frames and nodes between consult points are half of all revisits, but a revisit is cheap: the nodes were just
  walked and are in cache. More consult points or storing short frames would add stores, which cost cycles.
- Frames under an active instantiation (worldmonitor, supabase) and frames under a try/finally reduce label (openclaw)
  are never stored; both are exactness rules (notes/flow-memo.md), not tuning.
- Within flow walks on gstack, after this change the largest leaf costs are reading a flow node's AST node kind,
  `is_matching_reference`, and hash probes of `flow_node_reachable` and the loop caches, each under 0.8% of the run.
