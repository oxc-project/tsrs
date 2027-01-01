// A leaf (notes/mem-free-leaf-files.md): nothing imports it and its export table holds only its own declaration, which
// is not empty. With `--noEmit` the CLI frees its tree once it is checked, before a.ts is checked. The checker's scans
// over every module skip it, and since its table has an entry they resolve the queried symbol there, as asking it would.
import { getQ } from "./m";

export const fromLeaf = getQ();
