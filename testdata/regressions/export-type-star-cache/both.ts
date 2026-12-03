// The same module reached through `export type *` first and `export *` second: nothing stays type-only.
export type * from "./values2";
export * from "./importer2";
export * from "./values2";
