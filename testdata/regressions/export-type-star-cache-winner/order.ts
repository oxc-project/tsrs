// With isolatedModules, re-exporting an import that resolves through an `export type *` is TS1448 unless that
// `export type *` is in this file. Each module below reaches `alpha` through this file's `export type *` and another
// one, so an error here means the other one was written last.
export type * from "./re-a";
import { alpha as w1 } from "./w1";
import { alpha as w2 } from "./w2";
import { alpha as w3 } from "./w3";
import { alpha as w4 } from "./w4";
import { alpha as w5 } from "./w5";
export { w1, w2, w3, w4, w5 };
