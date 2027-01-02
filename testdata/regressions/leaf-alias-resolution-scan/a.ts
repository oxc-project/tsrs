// The error prints `{ a: Q; }`. `Q` is not imported here, so the node builder asks every module of the program whether
// it re-exports `Q` (getAlternativeContainingModules). Asking c.ts resolves its `export =` alias, which checks the
// class expression (c.ts).
import { getQ } from "./m";

export const x: string = { a: getQ() };
