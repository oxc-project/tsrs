// With its key set to its constraint, this mapped type's `as` clause is a union of 10^5 strings. Asking whether the
// type is generic instantiates that clause, so every template literal type that holds `M` reports TS2590 at its site:
// once in a.ts and once in b.ts, whichever is checked first.
type D = "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9";
export type M = { [K in D as `${K}${K}${K}${K}${K}`]: number };
