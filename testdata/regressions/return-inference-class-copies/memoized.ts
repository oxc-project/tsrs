// Relating `plugin` to these two function types infers from `AnyApp | Promise<AnyApp>` to `plugin`'s return type with
// no budget (instantiateSignatureInContextOf, as tsgo does); the inference memo stores the second of those walks. The
// call below makes the same walk with a budget, which the memo must not answer: in --fast it stops after 100,000 steps
// and reports TS2589, as in index.ts.
import { App, type AnyApp } from "kit";
import { plugin } from "plugin";

export const f1: () => AnyApp | Promise<AnyApp> = plugin;
export const f2: () => AnyApp | Promise<AnyApp> = plugin;
new App().use(plugin());
