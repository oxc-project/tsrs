# Links of a checker's own symbols beside the symbol (2026-12-31)

## What changed

A symbol that a checker makes (`Checker::new_symbol`, `Checker::new_shared_data_symbol`) has its `ValueSymbolLinks` (type,
target, mapper) in the 16 bytes in front of it (`ast::LinksRoom`). `ValueLinkStore` reads them there. Symbols of the binder,
which all checkers share, and symbols of another checker keep their links in the table by id.

Reading the type of an instantiated property took five dependent places: the symbol for its id, the index, the group of ids,
the list of chunks and the links. Now it is the symbol and the 16 bytes before it.

- A symbol still gets its id when its links are first asked for, as in Go. Ids are visible in the names of unique symbols.
- The last word of the links holds the number of the checker that made the symbol, from the moment the symbol exists. Another
  checker that meets the symbol uses its own table. That happens: the API server lets a client ask one project about a symbol that
  another project's checker made.
- **No number is given twice.** A number has 29 bits, and checkers that come after the last one keep all links in the table. An early
  version had 16 bits. There the 65,536th checker of a process took the first one's links for its own, without any error.
- The word is atomic, because the other checker reads the number while the owner may set the bits beside it. In a plain `Cell`
  that is a data race (Miri reports it).
- One of those bits (`MADE`) keeps Go's `Has` and `TryGet` right: links that nobody asked for don't exist. Two are the mode, which
  was in the tag bits of a pointer. The number of `unsafe` sites falls by one.
- Builds with the shared graph keep all links in tables: a fork can't write to the seed's symbols.

The idea is FTL TS's (`OwnSymbol`, MIT). With it switched off there, that compiler needed 5.4% more cycles on the monorepo below.

## Second step: the links of a mapped type's members

A member of a mapped type (`Pick`, `Partial`, …) has its `MappedSymbolLinks` (key type, original property) in 8 more bytes in
front of the first ones (`Symbol::new_behind_mapped_links`, `ValueLinkStore::mapped`). They were the largest of the tables of
links by address: 1.27 million entries on sentry with 16 checkers, 1.2 million on t3code-server, each 10 to 21 bytes in the
table besides its 8 bytes of links. The number in the first links says whose they are, and it is checked before they are looked at.
Properties of spread objects have such links, too. They are few, and theirs stay in the table.

## Numbers

Release builds with `--fast` against main 9ce42d10, one process at a time, same output everywhere. Two builds of nearly the same code
can differ by 2% in time only through where the linker puts their functions. So each version was linked in several random orders of
its functions, eight if nothing else is said, and the numbers are means with their standard error. Time, CPU time, peak memory:

| 16 checkers | first step | both steps |
| --- | --- | --- |
| a large private monorepo | -1.6% ±0.4, -1.6%, -0.6% | -2.7% ±0.2, -2.8%, -1.7% |
| 22 projects, geometric mean | -1.2% ±0.1, -1.0%, -0.3% | -1.7% ±0.1, -1.5%, -0.9% |
| with profiles, as the releases are built: the monorepo, seven orders | -2.7% ±0.5, -3.0%, -0.6% | -3.5% ±0.4, -3.8%, -1.8% |
| with profiles: 22 projects, seven orders | -1.7% ±0.3, -1.8%, -0.6% | -2.1% ±0.3, -2.3%, -1.0% |

| other settings | first step | both steps |
| --- | --- | --- |
| the monorepo, one checker | -1.4% ±0.3, -1.4%, -0.3% | -2.1% ±0.2, -2.1%, -0.9% |
| the same with profiles, seven orders | -2.5% ±0.2, -2.5%, -0.3% | -3.3% ±0.3, -3.3%, -0.9% |
| 22 projects, one checker | -0.7% ±0.2, -0.6%, -0.2% | -0.9% ±0.1, -0.8%, -0.5% |
| the monorepo, default mode, four checkers | -1.6% ±0.6, -1.3%, -0.5% | -2.3% ±0.7, -1.8%, -1.2% |
| 22 projects, default mode, four checkers, four orders | -0.8% ±0.2, -0.7%, -0.1% | -1.4% ±0.2, -1.2%, -0.8% |
| seven of the projects on x86 (AMD EPYC), 16 checkers | -1.1% ±0.2, -1.1%, -0.5% | -2.1% ±0.2, -2.2%, -1.4% |

## Measured and rejected (do not redo)

- **Plain fields for mappers** instead of tagged words: not built. All mapper code together takes 1.5% of the cycles.
- **The literal type of a property's name kept in unused links** (Go looks it up in the table of string literals each time):
  no change in cycles in four paired samples, 0.1% fewer instructions over the catalog (mikro-orm 0.7%), for 80 lines.
