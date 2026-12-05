// A barrel whose traversal reaches `export type *`: the first importer to resolve it caches it, the others reuse it.
export type * from "./values";
export * from "./extra";
