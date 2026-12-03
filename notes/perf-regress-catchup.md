# perf-regress-catchup: where the 7.1 nightly catch-up made tsrs slower than tsrs main, and why

Dated 2026-12-03. Stacked on the lookups and union-building changes (notes/perf-lookups-catchup.md,
notes/perf-unionbuild-catchup.md); the analysis and the first results table were measured on
`max/ts-catchup-1` at 2e2d53594cd9 (batch 1 of the move to the Dec 2 nightly, with upstream's
lazy member layouts, notes/typescript-7.1-nightly-ports.md entry 09). "Main" is tsrs main at 37790500e511. Every
number is single-threaded user-space instructions of release builds on one m8g.4xlarge unless it says otherwise;
call counts are exact (uprobes), not sampled.

## What looked like a regression and was not

- **t3code-server `get_type_of_symbol` (+0.94 G in the sampled profile).** The base calls it 26.15M times, main
  26.21M, through the same code; the base runs 5.2% fewer instructions (43.44 G vs 45.83 G) and about 7% fewer cycles
  than main on this project. The sampled "self" gap is skid onto a cache-missing load in its links lookup (one
  instruction after the load takes 18% of its samples). Instruction-sampled per-function deltas of this size are not
  evidence on their own; compare exact totals or call counts.
- **Heap temporaries in `resolve_object_type_members` / `set_structured_type_members`.** `mi_malloc_aligned` under
  member resolution is 0.06% of t3code-server. Not worth a change.

## What was a regression, and the fix (branch max/perf-regress)

Go's `getUnmatchedPropertiesWorker` now walks the target's layout properties (uninstantiated) and, for a matched
property in discriminant mode or the unmatched one, looks the target property up again by name
(`targetProp = getPropertyOfType(target, targetProp.Name())`). Main had the instantiated properties in hand and never
did that. On t3code-server the walk made 7.48M such lookups (7.26M from inference's `typesDefinitelyUnrelated`);
main's whole run makes 6.66M property lookups. Each one hashes the name, reduces the target's apparent type and
searches a member table.

The fix answers the lookup without searching when the answer is already known, and otherwise falls back to it:

- a plain object target (its own reduced apparent type, members resolved, not a module): the member at layout
  position `i` is layout slot `i` for a lazy type, and the listed property itself otherwise, when it is a value member;
  an empty slot (a base type without the property) is the answer too when no `Object` or `Function` member has the
  name, as in the source lookup, so the slot is visited once, as in Go;
- the target's reduced apparent type is what `get_property_of_type` searches (it uses nothing else after its first
  line), so the walk computes it once and keys the cases on it;
- a union or intersection target: its properties come from its property cache with the same augment flag the lookup
  uses, so the listed property is the answer (checked by the identity of the property list, so a list belonging to a
  further apparent type is not trusted). This replaces the lookups change's skip, which tested only that the union
  is its own reduced apparent type and covered no object target;
- a mapped target that is its own reduced apparent type: its properties are its resolved members.

Release results: see the table at the end. Default-mode `--extendedDiagnostics` counts are identical on all 22
projects (same algorithm, same symbols created, in the same order).

## Measured and dropped

- Looking the source property up by layout position when source and target share a layout: shared layouts are rare
  in this walk; screen builds were slower on 20 of 21 projects (Compiler-Unions +0.20%).
- Switching the source lookups to the source's reduced apparent type after the first full lookup (1.19M of the 1.27M
  slow source lookups on t3code-server are mapped types): -0.13% on t3code-server, noise elsewhere; not worth the
  added assumption that asking for the reduced type twice creates nothing. Main does the same lookups, so this is
  not a catch-up regression.
- Folding the plain-object conditions of `resolved_property_source` into the new helper: up to +0.11% on several
  projects (inlining moved on other hot paths).

## Left for the layouts work (not changed here)

- **Compiler-Unions default (+1.66% vs main before the fix, about +1.3% after).** The rest is under the same walk:
  source lookups through lazy layouts and inherited slots filled by a by-name lookup in the base type
  (`get_property_at` with `base_index >= 0`), plus per-call overhead of `get_layout_properties_of_type` and
  `get_properties`. Call counts: `get_property_at` 960k, `get_member_hashed` 967k, `get_properties` 183k.
- **`--fast` instructions and peak memory (date-fns +1.8% instructions, +1.9% RSS; mikro-orm +1.7% RSS;
  formbricks-web +2% RSS).** `create_member_layout` calls `get_properties_of_type` on a base type that is not a class
  or interface reference (an intersection), which creates every property of that intersection. date-fns `--fast`:
  17,447 of 24,152 union/intersection property creations happen there (main: never); mikro-orm `--fast`: 1.87M vs
  1.62M creations, 273k of them there; symbols +16k (date-fns), +175k (mikro-orm), +111k (formbricks-web). Go's
  default mode does the same, so default-mode counts are unaffected; main's `--fast` lazy tables created only the
  properties that were looked up. An exact fix needs a layout that can hold such a base's names without their
  symbols, a new mechanism. Building a layout itself also costs 3.2% of date-fns `--fast` (main's lazy tables 1.3%):
  a name map, a re-hash per member, a symbol table and two `sort_symbols` per layout.

## Release results alone (finalist, against `max/ts-catchup-1`, 22 catalog projects, m8g.4xlarge)

| mode | instructions geomean | best | worst | peak RSS geomean |
| --- | --- | --- | --- | --- |
| default | 0.99398 | t3code-server 0.94894, opencode-core 0.98378, typeorm 0.99338, mikro-orm 0.99399 | date-fns 0.99989 | +0.05% (worst mikro-orm +0.58%) |
| `--fast` | 0.99670 | t3code-server 0.99074, opencode-core 0.99308, typeorm 0.99349 | date-fns 0.99986 | +0.01% (worst Compiler-Unions +0.48%) |

No project is slower. Diagnostics and exit codes are identical at 1 and 4 checkers in both modes; `--extendedDiagnostics`
counts are identical on all 22 projects in both modes; conformance 13,732 passes as the base with no new failure;
`tsrs_cli` integration tests, warnings-denied Clippy and `tools/lint/source.mjs` pass. mikro-orm's own instruction
count varies by up to 0.3% between identical runs, so its per-project numbers here are within noise.
