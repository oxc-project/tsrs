import { groupBy } from "./lib";
export const groups = groupBy([new Set([["b"]])], (x) => "k").values();
