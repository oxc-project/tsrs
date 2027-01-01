# mem-symbol-table-index: a 16-bit position index for symbol tables

A symbol table with more than 16 entries keeps a hash index of entry positions. It was a boxed hashbrown
`HashTable<u32>`: 5 bytes per bucket plus the box, and each growth hashed every key's text again. It is now
`PositionIndex` (crates/tsrs_ast/src/symbol.rs): triangular probing over 16-bit slots (32-bit above 65,536 slots), at
most three quarters full. A slot holds only a position. The entry already has 12 bits of the key's hash, and the home
slot comes from those bits first, so an index of up to 4,096 slots is rebuilt without reading a symbol or a name.

Why now: an allocation profile of mui-docs at the default checker count put about half of the sampled heap in symbol
tables, most of it in union and intersection property caches (390 entries on average).

Prior work: notes/mem-checker-heap.md change 6 (8/16-bit positions, -1.4% to -1.5% peak) was rejected for +0.39%
instructions under the old bar. #319 had a linear-probing index with a hash tag per slot (-0.50% instructions) that was
lost when it was merged with #327. What is different here is taking the home slot from the entry's fingerprint.

## The name hash had to be fixed

The first version cost lobehub +4.9% single-threaded instructions and 5-8% wall time: 125 probes per lookup in its
1,024-slot tables. Those hold tuple members named "0" to "384", and `hash_name` gave names of 1 to 3 bytes nearly
constant top bits (2 distinct 12-bit values for those 385 names, 5 for the 676 two-letter names). hashbrown took its
buckets from the low bits, which hid it, but the entries' fingerprints were useless for such names. Names of fewer than
8 bytes are now multiplied by a constant instead of by each other. `name_hash_spreads_similar_names` checks the spread.

## Triangular probing

Names of exactly 8 bytes still cluster: their first and last 8 bytes are the same word, so the hash is close to a
square. With linear probing, 3,000 names like "node0000" took 27 probes per hit and 160 per miss (22 and 120 ns, against
4 and 5 ns with hashbrown). Steps of 1, 2, 3, ... bring that to 4 and 11 (9 and 16 ns), and halve the probes of a miss in
a full index of well-spread names. `index_probes_stay_short` checks it.

Single-threaded instructions, linear -> triangular, against 53c59aae (medians of 3, thin LTO): mui-docs -2.13% -> -2.26%,
cal-diy -3.81% -> -3.86%, supabase-studio -0.76% -> -0.78%, webpack -0.15% -> -0.17%, storybook -0.43% -> -0.46%,
playwright -0.35% -> -0.37%. Peak RSS is the same.

## Tradeoff: the fingerprint rejects less

The home slot and the entry's fingerprint use the same 12 hash bits, so in a large table the entries on a probe sequence
often share the fingerprint's hash bits too, and only the length tells them apart. In a simulation of a full index of
4,096 slots (3,072 entries), about 3% of misses on real identifier names met an entry with the same fingerprint, and
about half when all names had the same length. Each of those reads a symbol and its name and probes twice more. An index
of more than 4,096 slots also uses lower hash bits for the home slot. No measured project shows an instruction
regression from this.

## Result

The symbol table is the same with and without `--fast`, and so is the gain. The final version (triangular probing)
against 53c59aae, release builds, changes in percent; medians of 3 single-threaded and 7 default-checker runs with
`TSRS_FAST=1`, 2 and 5 without:

| project | mode | single: instructions | RSS | default checkers: instructions | RSS |
| --- | --- | ---: | ---: | ---: | ---: |
| mui-docs | fast | -1.55 | -5.68 | -2.31 | -7.75 |
| cal-diy | fast | -0.68 | -2.82 | -0.73 | -2.79 |
| supabase-studio | fast | -0.76 | -1.37 | | |
| storybook | fast | -0.48 | -1.56 | -1.96 | -2.59 |
| webpack | fast | -0.20 | -0.57 | -0.49 | -1.56 |
| mui-docs | default | -1.51 | -5.84 | -1.83 | -5.13 |
| cal-diy | default | -0.69 | -1.68 | -0.89 | -3.41 |
| storybook | default | -0.45 | -1.78 | -0.64 | -2.09 |

Wall time is flat, and output and exit codes are identical in these runs.

The full catalog was measured with linear probing, before the change above.

Apple Silicon, 10 cores, macOS; release builds with debug information; `TSRS_FAST=1`; medians of 7 interleaved pairs
after a warmup, from `/usr/bin/time -l`. Changes in percent, RSS in MiB. Base 53c59aae.

| project | single: instructions | RSS | wall | default checkers: instructions | RSS, MiB | RSS | wall |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| vscode | -0.23 | -0.96 | +0.16 | -0.27 | 1792 -> 1773 | -1.05 | -0.18 |
| xstate-main | -0.23 | -0.45 | -0.54 | -0.31 | 220 -> 219 | -0.65 | +0.12 |
| webpack | -0.18 | -0.50 | -0.15 | -0.43 | 397 -> 395 | -0.87 | +1.28 |
| mui-docs | -1.45 | -5.91 | +0.04 | -1.60 | 1272 -> 1184 | -6.86 | +0.65 |
| Compiler | -0.08 | -0.51 | +0.26 | -0.24 | 72 -> 71 | -0.83 | +0.12 |
| Compiler-Unions | +0.02 | -0.63 | -0.27 | -0.07 | 77 -> 76 | -1.32 | -0.87 |
| cal-diy | -0.63 | -2.80 | +0.01 | -0.64 | 1318 -> 1288 | -2.46 | +0.03 |
| formbricks-web | -0.40 | -0.74 | +0.04 | -0.47 | 1532 -> 1508 | -1.46 | -0.09 |
| supabase-studio | -0.66 | -0.76 | -0.16 | -1.35 | 1278 -> 1245 | -2.63 | -1.13 |
| t3code-server | -0.09 | -0.69 | -0.19 | -0.12 | 1212 -> 1205 | -0.59 | -0.94 |
| mikro-orm | -0.41 | -0.41 | -0.13 | -0.40 | 1322 -> 1304 | -1.44 | -0.67 |
| next-packages-next | -0.22 | -0.80 | +0.27 | -1.10 | 546 -> 537 | -1.65 | -0.56 |
| next-root | -0.18 | -0.70 | +0.07 | -0.11 | 411 -> 408 | -0.81 | -0.62 |
| storybook | -0.45 | -1.53 | -0.04 | -1.77 | 384 -> 374 | -2.59 | -1.10 |
| nuxt | -0.22 | -0.53 | +0.32 | -0.47 | 383 -> 379 | -1.26 | -1.47 |
| playwright | -0.34 | -0.59 | -0.49 | -1.19 | 361 -> 353 | -2.29 | -1.42 |
| drizzle-orm | -0.16 | -1.83 | -0.46 | +0.06 | 389 -> 387 | -0.26 | -1.02 |
| typeorm | -0.03 | -0.25 | +0.81 | -0.30 | 212 -> 211 | -0.35 | -0.06 |
| date-fns | -0.12 | -0.35 | +0.72 | -0.27 | 155 -> 154 | -1.00 | -0.82 |
| opencode-core | +0.00 | -0.06 | +0.08 | +0.08 | 1307 -> 1297 | -0.02 | +0.58 |
| lobehub | -0.24 | -0.63 | -0.32 | -0.11 | 4766 -> 4704 | -1.35 | +0.09 |
| sentry | -0.42 | -2.30 | +0.05 | -0.53 | 1728 -> 1681 | -2.62 | +0.13 |

Output and exit codes are identical in every run, also without `--fast` (22 projects, single-threaded and default).
Wall time is flat within the spread; no speedup is claimed.

drizzle-orm depends on which files the checkers steal with `--fast`. On 9cb24ea7 it was a repeatable +1.2% RSS over
60 pairs; on 53c59aae it is -1.2% over 40. With a fixed assignment (`--checkerAssignment locality`, 30 pairs) it falls
on both (-0.34%, -0.42%).

## Tried and dropped

The first three are on top of the final version, measured with `TSRS_FAST=1`.

- 8-bit slots for an index of up to 256 slots: no consistent RSS gain (single-threaded within 0.3 points on five
  projects), and more instructions on all of them, up to supabase-studio at +1.96% against 53c59aae instead of -0.76%.
- At most 7/8 full instead of three quarters: +0.15% to +0.52% single-threaded instructions on four projects, RSS within
  0.4% except storybook at the default checker count (-1.1%, within its spread).
- After a fingerprint collision, continuing in `search_symbol` from the entry found instead of searching again: -0.02% to
  -0.07% instructions on three projects, +1.72% on cal-diy.
- Multiplying the second word of 8 to 16 byte names by a constant in `hash_name`, on top of triangular probing: 7 and 9
  ns for the names above, but +0.03 to +0.4 points of instructions on the six projects.
- Trimming a union's or intersection's property cache once all its properties are resolved: -0.4% to +0.6% default RSS
  on five projects, noise.
- One raw heap block for the mask and slots instead of a boxed enum of slices: within 0.1% single-threaded instructions
  and the same memory, for six more unsafe sites.
