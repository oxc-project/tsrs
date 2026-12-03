# Flow walk and relation-cache lookups on the 7.1 catch-up (lane "flowrel", 2026-12-03)

Base: `max/ts-catchup-1` at 2e2d53594cd9. Branch `max/perf-flowrel`. Measured on one m8g.4xlarge: single-threaded
user-space instructions on the 22 catalog projects, default mode, release builds (`final.sh`), exact per-function and
per-line counts from `valgrind --tool=callgrind` on Compiler, Compiler-Unions, typeorm and vscode.

## Result

Commit 4407ff74f8 (release, 22 projects): default mode 0.99512 geomean instructions (Compiler 0.98893, typeorm
0.98928, vscode 0.98976, webpack 0.99264; least helped mui-docs 0.99917; no project worse), `--fast` 0.99504, peak
RSS geomean -0.02% default and -0.06% fast (worst drizzle-orm +0.71%). Every gate passed: identical outputs at 1 and 4
checkers in both modes, identical `--extendedDiagnostics` counts in both modes, conformance 13732 with no new
failure, integration tests, clippy, source lint. Below the hunt's -1% bar; it is a broad, small, mechanism-free gain.

Every change is exact: same answers, same calls with side effects, in the same order. Diagnostics and exit codes are
identical at 1 and 4 checkers in both modes, and default-mode Types, Instantiations and Symbols are identical.

## What changed (flow.rs, checker_06.rs; +92/-40 lines)

1. The flow memo fill is out of line and took 10 arguments; about half the memo frames (vscode: 7.0M frames, 3.2M
   stores) end without storing anything. The "does the memo keep this answer" test now runs inline
   (`flow_memo_keeps`) and the fill is called only when it stores. Its shadow-mode settle step is an inline length
   test with the loop in a cold function: with plain `#[inline]`, release builds stopped inlining it once it had two
   callers and paid a call per memo frame (+0.14% on typeorm by exact count).
2. A branch label reads its antecedents directly when no reduce label is active (`reduce_depth == 0`, which the memo
   already relies on), instead of borrowing the reduce-label `RefCell` and searching an empty list.
3. `is_matching_reference`:
   - an identifier reference can only match an identifier, `this`, a variable declaration or a binding element:
     any other target returns `false` before the `this`-in-type-query test (6.8M calls on vscode);
   - a property-access reference compares its name's text with the target's directly and builds nothing when the
     target is not an access expression. Before, every test built the reference's accessed name first (3.85M times
     on vscode, about 185 instructions each, 0.9% of the run). Element-access references keep the old path (below).
4. `get_flow_state` is inline and its arena allocation is cold (5.8M calls on vscode).
5. `get_control_flow_container` tests its stop kinds in one `match` on the kind. LLVM had compiled the original
   `||` chain into a range check plus five compares per ancestor; the match is a single switch. This walk runs twice
   per identifier check and was 0.77% of vscode.

## Measured and rejected

- Second relation-cache lookup in `recursive_type_related_to` after `is_type_related_to` missed for two object types:
  on Compiler-Unions it runs 14k times against about 290k first lookups, so skipping it is at most 0.04%. The
  `RefCell` bookkeeping in `Relation::lookup` is about 0.05%. Not built.
- Stack `SmallVec`s instead of the two heap `Vec`s per branch-label evaluation: 0.01% (screen), not worth the code.
- Skipping or caching the accessed name of an element-access reference (`obj[key]` re-resolves `key` by name on every
  matching test: 39k calls, 0.3% of typeorm): `try_get_name_from_entity_name_expression` can create types and read a
  declaration's type mid-resolution, so skipping or caching it could change type order or a circularity answer.
- A per-kind lookup table for the control-flow-container test: would need a second copy of the function-like kind
  list or an unsafe i16-to-Kind conversion; the plain match got most of it.
- The instruction-sampled profile overstates `get_type_at_flow_node`: 46% of its samples on vscode land on the compare
  right after the memo slot load (a cache miss), one instruction. Its exact share is 2.35% of vscode, about half its
  sampled share.

## Leads outside this lane

- Path utilities (`has_relative_path_segment`, `get_encoded_root_length`, `combine_paths_into`) are 3.2% of typeorm's
  instructions.
- `Checker::is_in_ambient_or_type_node` walks every ancestor to the root on each property access check (0.22% of
  vscode).
- `Node::text` is 2% of vscode and 1.8% of typeorm; an identifier's text costs about 65 instructions.
