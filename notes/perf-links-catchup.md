# Link-store lookups, the type-of-symbol fast path and inference stacks (on the 7.1 nightly catch-up)

Base: the catch-up's first batch (`2e2d5359`). Every change keeps the same algorithm and the same answers in the same
order: diagnostics and exit codes are byte-identical on the 22 catalog projects, and default-mode
`--extendedDiagnostics` counts (types, instantiations, symbols) are unchanged.

## What changed

1. `get_type_of_symbol`'s cached-type fast path covered only instantiated symbols and variables / properties, but
   every per-kind branch except the error fallthrough (deferred, mapped, reverse-mapped, accessor, function / method /
   class / enum / value module, enum member, alias) returns `value_symbol_links.resolved_type` when it is set. The fast
   path now covers them all. On t3code-server, half of the out-of-line `SymbolArenaLinkStore<ValueSymbolLinks>::get`
   came from `get_type_of_mapped_symbol` cache hits.
2. The checker-local id generators (`NodeIdGenerator`, `SymbolIdGenerator`) reserve a block and CAS the id in a
   `#[cold]` out-of-line function, as the ordinary-id `assign_*_id` functions already did, instead of inlining that
   into every link-store lookup.
3. The inference source and target stacks are `RelaterStackEntry` stacks, so `invoke_once` uses
   `is_deeply_nested_on_stack`, which keeps each entry's recursion identity once a walk has computed it, as the
   relater's stacks do. `TSRS_DEEP_NESTED=shadow` (every kept walk re-checked against a fresh one) found no mismatch
   on mikro-orm, t3code-server, opencode-core, vscode, Compiler and sentry.
4. Link stores key on the 32-bit id word the AST stores (`get_raw_*_id`, `get_assigned_raw_*_id`,
   `links::split_raw_id`: the tag bit picks the block or ordinary store, the low 31 bits are the key) instead of
   decoding it to Go's 64-bit id and then back to a key with `dense_link_key` and `u32::try_from`. That round trip was
   about 14 of the ~55 instructions of `get_type_of_symbol`'s cached return. The ids are unchanged.
5. `IdLinkStore::narrow_slot` reads the group's 2-byte offset before its rare 4-byte dense form: offsets written
   before a group turns dense stay valid, so only a zero offset needs the dense form.
6. `get_type_of_symbol` is split into an `#[inline]` cached check and an out-of-line worker (+55 KB of text, 0.2%).
7. `get_resolved_symbol` likewise: an `#[inline]` read of the resolved symbol through `try_get_if_id_assigned`, and
   an out-of-line worker that resolves it.

## Measured and not kept

- `invoke_once` writing its exit priority through an index into a side vector instead of a second `visited` lookup:
  vscode -0.17%, nothing elsewhere, -0.04% geomean. The second lookup is cache-warm; the cost on vscode is the first
  probe of one very large `visited` table missing cache (annotate: samples on the control-group and key loads). In an
  instruction-sampled profile, those misses inflate the hashing functions about fivefold through skid (`get_mut` showed
  0.87% self on vscode; removing it saved 0.17% of instructions).

- The same inline split for `resolve_alias` (a hashed `LinkStore`): -0.02% geomean, four projects up to +0.08%.

## Result

Release builds on one m8g.4xlarge, single-threaded user-space instructions, candidate / base, 22 projects: default
0.98617 (t3code-server 0.9663, sentry 0.9766, opencode-core 0.9787, Compiler 0.9792; least date-fns 0.9938; none
worse), `--fast` 0.98661. Peak RSS geomean +0.01% default, -0.00% `--fast` (largest mikro-orm +0.87%). Conformance
13,732 passing as the base, no new integration failure, clippy and the source lint clean.

## Left

- Direct 32-value groups for `IdLinkStore<ValueSymbolLinks>` (no offset / chunk indirection) would save a few more
  instructions per lookup but is a store redesign with a memory trade-off; not tried.
- `get_unmatched_properties_worker_ex` is now the largest caller of `get_type_of_symbol` on t3code-server; another lane
  works on that walk.
