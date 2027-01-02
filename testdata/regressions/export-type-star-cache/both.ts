// ./values2 is reached through `export type *` first and `export *` second, so its names are not type-only. The names
// ./importer2 gets through `export type *` (alpha, beta, Gamma, Delta) stay type-only.
export type * from "./values2";
export * from "./importer2";
export * from "./values2";
