// ./mid is reached through `export type *` before the cached hub-mid, which also reaches it. Walked again, hub-mid
// stops at ./mid, so only mid's own names are values; `deepValue`, which mid gets from ./deep, stays type-only.
export type * from "./mid";
export * from "./hub-mid";
